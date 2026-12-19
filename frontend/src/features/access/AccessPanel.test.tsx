import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { Application, Credential, Grant, Provider } from '../../api';
import { answer, renderWithProviders } from '../../test/render';
import { AccessPanel } from './AccessPanel';
import { access, page, provider, secret, service } from '../../test/fixtures';

/**
 * One drawer gives a service access to an API, from either side, and edits the limits of an access.
 * What is protected: the body each save sends, that a missing secret sends the reader to the API's
 * page instead of asking for it here, and that an open API needs nothing from the reader.
 */

const fetchMock = vi.fn();

type World = { services?: Application[]; providers?: Provider[]; secrets?: Credential[]; accesses?: Grant[] };

function serve({ services = [service()], providers = [provider()], secrets = [secret()], accesses = [] }: World = {}, write: (url: string, body: unknown) => Response = () => answer(200, { id: 'new' })) {
  fetchMock.mockImplementation((path: string, init?: RequestInit) => {
    const url = String(path);
    if ((init?.method ?? 'GET') !== 'GET') return Promise.resolve(write(url, JSON.parse(String(init?.body ?? 'null'))));
    if (url.includes('/applications')) return Promise.resolve(answer(200, services));
    if (url.includes('/providers')) return Promise.resolve(answer(200, page(providers)));
    if (url.includes('/credentials')) return Promise.resolve(answer(200, secrets));
    if (url.includes('/grants')) return Promise.resolve(answer(200, accesses));
    return Promise.resolve(answer(200, []));
  });
}

const writes = () =>
  fetchMock.mock.calls
    .filter(([, init]) => (init?.method ?? 'GET') !== 'GET')
    .map(([path, init]) => ({ path: String(path), method: init.method as string, body: JSON.parse(String(init.body)) }));

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal('fetch', fetchMock);
});

describe('AccessPanel', () => {
  it('draws nothing while closed', () => {
    serve();
    renderWithProviders(<AccessPanel open={false} onClose={vi.fn()} serviceId="s1" />);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('opened from a service, picks the API and adds an access without limits', async () => {
    serve({ providers: [provider(), provider({ id: 'p2', name: 'GitHub', slug: 'github' })], secrets: [secret(), secret({ id: 'c2', providerId: 'p2' })] });
    const onClose = vi.fn();
    const user = userEvent.setup();
    renderWithProviders(<AccessPanel open onClose={onClose} serviceId="s1" />);

    const dialog = await screen.findByRole('dialog', { name: 'Add an API' });
    expect(await within(dialog).findByText('orders-api')).toBeInTheDocument();
    await user.selectOptions(await within(dialog).findByLabelText('API'), 'GitHub');
    await user.click(within(dialog).getByRole('button', { name: 'Add access' }));

    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(writes()).toEqual([
      {
        path: '/api/admin/grants',
        method: 'POST',
        body: {
          applicationId: 's1',
          providerId: 'p2',
          credentialId: 'c2',
          enabled: true,
          rateLimitPerMinute: 0,
          rateLimitBurst: 0,
          pathPrefix: null,
          methods: [],
          allowAccountIdentity: true,
          graphqlOperations: [],
          graphqlRootFields: [],
        },
      },
    ]);
    expect(await screen.findByText('orders-api can now call GitHub.')).toBeInTheDocument();
  });

  it('opened from an API, picks the service and sends the limits typed', async () => {
    serve({ services: [service(), service({ id: 's2', name: 'billing-worker' })], accesses: [access()] });
    const user = userEvent.setup();
    renderWithProviders(<AccessPanel open onClose={vi.fn()} apiId="p1" />);

    const dialog = await screen.findByRole('dialog', { name: 'Allow a service' });
    const picker = await within(dialog).findByLabelText('Service');
    // orders-api already has this access: it is not offered twice.
    expect(within(picker).queryByRole('option', { name: 'orders-api' })).not.toBeInTheDocument();
    await user.selectOptions(picker, 'billing-worker');
    await user.type(within(dialog).getByLabelText(/^Path/), 'v1/orders');
    await user.click(within(dialog).getByRole('checkbox', { name: 'POST' }));
    await user.click(within(dialog).getByRole('checkbox', { name: 'GET' }));
    await user.type(within(dialog).getByLabelText(/Calls per minute/), '60');
    await user.click(within(dialog).getByRole('button', { name: 'Add access' }));

    await waitFor(() => expect(writes()).toHaveLength(1));
    expect(writes()[0].body).toMatchObject({
      applicationId: 's2',
      providerId: 'p1',
      credentialId: 'c1',
      pathPrefix: '/v1/orders',
      methods: ['GET', 'POST'],
      rateLimitPerMinute: 60,
      rateLimitBurst: 0,
    });
  });

  it('asks to choose before saving', async () => {
    serve();
    const user = userEvent.setup();
    renderWithProviders(<AccessPanel open onClose={vi.fn()} serviceId="s1" />);
    await user.click(await screen.findByRole('button', { name: 'Add access' }));
    expect(screen.getByRole('alert')).toHaveTextContent('Choose an API');
    expect(writes()).toEqual([]);
  });

  it('sends the reader to the API’s page when it has no secret, and saves nothing', async () => {
    serve({ secrets: [] });
    const user = userEvent.setup();
    renderWithProviders(<AccessPanel open onClose={vi.fn()} serviceId="s1" />);

    await user.selectOptions(await screen.findByLabelText('API'), 'Stripe · Secret missing');
    expect(screen.getByText(/Stripe has no secret yet\./)).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Add secret' })).toHaveAttribute('href', '/apis/p1');
    expect(document.querySelector('input[type="password"]')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Add access' }));
    expect(writes()).toEqual([]);
  });

  it('creates the record an open API needs, silently, then the access', async () => {
    const open = provider({ id: 'p3', name: 'Open Data', slug: 'open-data', authType: 'NONE' });
    serve({ providers: [open], secrets: [] }, (url) => answer(200, { id: url.includes('/credentials') ? 'c9' : 'g9' }));
    const user = userEvent.setup();
    renderWithProviders(<AccessPanel open onClose={vi.fn()} serviceId="s1" />);

    await user.selectOptions(await screen.findByLabelText('API'), 'Open Data');
    await user.click(screen.getByRole('button', { name: 'Add access' }));

    await waitFor(() => expect(writes()).toHaveLength(2));
    expect(writes()[0]).toMatchObject({ path: '/api/admin/credentials', body: { name: 'open-data-open', providerId: 'p3', authType: 'NONE', secret: null, enabled: true } });
    expect(writes()[1]).toMatchObject({ path: '/api/admin/grants', body: { applicationId: 's1', providerId: 'p3', credentialId: 'c9' } });
  });

  it('edits the limits of an access, keeping what it does not show', async () => {
    serve({
      providers: [provider({ graphqlPath: '/graphql', connectionAuthorizationUrl: 'https://stripe.example/authorize' })],
      accesses: [access({ enabled: false, pathPrefix: '/v1', methods: ['GET'], rateLimitPerMinute: 30, rateLimitBurst: 5, graphqlOperations: ['QUERY'], graphqlRootFields: ['orders'] })],
    });
    const onClose = vi.fn();
    const user = userEvent.setup();
    renderWithProviders(<AccessPanel open onClose={onClose} accessId="g1" />);

    const dialog = await screen.findByRole('dialog', { name: 'Edit limits' });
    expect(await within(dialog).findByLabelText(/^Path/)).toHaveValue('/v1');
    expect(within(dialog).getByRole('checkbox', { name: 'GET' })).toBeChecked();
    expect(within(dialog).getByRole('checkbox', { name: 'query' })).toBeChecked();

    await user.click(within(dialog).getByRole('checkbox', { name: 'DELETE' }));
    await user.click(within(dialog).getByRole('checkbox', { name: 'mutation' }));
    await user.type(within(dialog).getByLabelText(/GraphQL root fields/), ', customer');
    await user.click(within(dialog).getByRole('checkbox', { name: 'May act as the signed-in account' }));
    await user.click(within(dialog).getByRole('button', { name: 'Save limits' }));

    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(writes()).toEqual([
      {
        path: '/api/admin/grants/g1',
        method: 'PUT',
        body: {
          applicationId: 's1',
          providerId: 'p1',
          credentialId: 'c1',
          enabled: false,
          rateLimitPerMinute: 30,
          rateLimitBurst: 5,
          pathPrefix: '/v1',
          methods: ['GET', 'DELETE'],
          allowAccountIdentity: false,
          graphqlOperations: ['QUERY', 'MUTATION'],
          graphqlRootFields: ['orders', 'customer'],
        },
      },
    ]);
    expect(await screen.findByText('Limits saved.')).toBeInTheDocument();
  });

  it('hides the GraphQL and account limits on an API that offers neither', async () => {
    serve();
    renderWithProviders(<AccessPanel open onClose={vi.fn()} serviceId="s1" apiId="p1" />);
    await screen.findByRole('button', { name: 'Add access' });
    expect(screen.queryByText('GraphQL operations')).not.toBeInTheDocument();
    expect(screen.queryByRole('checkbox', { name: /signed-in account/ })).not.toBeInTheDocument();
  });

  it('keeps the panel open and says why when the save is refused', async () => {
    serve({}, () => answer(400, { detail: 'This service already has access to this API.' }));
    const onClose = vi.fn();
    const user = userEvent.setup();
    renderWithProviders(<AccessPanel open onClose={onClose} serviceId="s1" apiId="p1" />);
    await user.click(await screen.findByRole('button', { name: 'Add access' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('This service already has access to this API.');
    expect(onClose).not.toHaveBeenCalled();
  });

  it('says so when nothing is left to pick', async () => {
    serve({ accesses: [access()] });
    renderWithProviders(<AccessPanel open onClose={vi.fn()} apiId="p1" />);
    expect(await screen.findByText('No service is left to allow.')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Add access' })).toBeInTheDocument();
  });

  it('offers a retry when the records cannot be read', async () => {
    fetchMock.mockImplementation(() => Promise.resolve(answer(500, {})));
    const user = userEvent.setup();
    renderWithProviders(<AccessPanel open onClose={vi.fn()} serviceId="s1" />);
    expect(await screen.findByRole('alert')).toHaveTextContent('Something went wrong');
    expect(screen.queryByRole('button', { name: 'Add access' })).not.toBeInTheDocument();
    serve();
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByLabelText('API')).toBeInTheDocument();
  });

  it('says an access that is gone no longer exists', async () => {
    serve();
    renderWithProviders(<AccessPanel open onClose={vi.fn()} accessId="gone" />);
    expect(await screen.findByText('This no longer exists.')).toBeInTheDocument();
  });
});
