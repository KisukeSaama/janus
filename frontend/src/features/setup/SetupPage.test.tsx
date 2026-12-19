import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Application, Credential, Grant, Provider } from '../../api';
import { leaveFor } from '../../app/routes';
import { ADMIN, USER, answer, at, renderWithProviders } from '../../test/render';
import { access, page, provider, secret, service } from '../access/fixtures';
import { SetupPage } from './SetupPage';

/**
 * The setup flow writes up to four records and shows a key once. Protected here: what each path
 * sends and in which order, that nothing is written before "Connect", that a refusal midway removes
 * what was created, that going back loses nothing, and that a typed secret never reaches the markup.
 */

vi.mock('../../app/routes', async (original) => ({
  ...(await original<typeof import('../../app/routes')>()),
  leaveFor: vi.fn(),
}));

const SENTINEL = 'sk_live_SENTINEL_never_render_me';
const fetchMock = vi.fn();

type World = { services?: Application[]; providers?: Provider[]; secrets?: Credential[]; accesses?: Grant[]; local?: boolean };
type Write = (url: string, method: string, body: unknown) => Response | undefined;

/** What the server answers a write with, unless the test says otherwise. */
const created: Write = (url, method) => {
  if (method === 'DELETE') return answer(204);
  if (url.endsWith('/providers')) return answer(200, provider({ id: 'p9', name: 'Payments', slug: 'payments' }));
  if (url.includes('/credentials')) return answer(200, secret({ id: 'c9', providerId: 'p9' }));
  if (url.endsWith('/applications')) return answer(200, { application: service({ id: 's9', name: 'orders-api' }), apiKey: 'jns_key_shown_once' });
  return answer(200, { id: 'g9' });
};

function serve({ services = [], providers = [], secrets = [], accesses = [], local = false }: World = {}, write: Write = () => undefined) {
  fetchMock.mockImplementation((path: string, init?: RequestInit) => {
    const url = String(path);
    const method = init?.method ?? 'GET';
    if (url.startsWith('/gateway/')) return Promise.resolve(answer(200, {}));
    if (method !== 'GET') {
      const body = init?.body ? JSON.parse(String(init.body)) : undefined;
      return Promise.resolve(write(url, method, body) ?? created(url, method, body)!);
    }
    if (url.includes('/providers/capabilities')) return Promise.resolve(answer(200, { privateDestinations: local }));
    if (url.includes('/applications')) return Promise.resolve(answer(200, services));
    if (url.includes('/providers')) return Promise.resolve(answer(200, page(providers)));
    if (url.includes('/credentials')) return Promise.resolve(answer(200, secrets));
    if (url.includes('/grants')) return Promise.resolve(answer(200, accesses));
    return Promise.resolve(answer(200, []));
  });
}

const writes = () =>
  fetchMock.mock.calls
    .filter(([path, init]) => (init?.method ?? 'GET') !== 'GET' && !String(path).startsWith('/gateway/'))
    .map(([path, init]) => ({ call: `${init.method} ${String(path).replace('/api/admin', '')}`, body: init.body ? JSON.parse(String(init.body)) : undefined }));
const calls = () => writes().map((write) => write.call);

const next = (user: ReturnType<typeof userEvent.setup>) => user.click(screen.getByRole('button', { name: 'Continue' }));
const connect = (user: ReturnType<typeof userEvent.setup>) => user.click(screen.getByRole('button', { name: 'Connect' }));

beforeEach(() => {
  fetchMock.mockReset();
  vi.mocked(leaveFor).mockReset();
  vi.stubGlobal('fetch', fetchMock);
  at('/setup');
});
afterEach(() => at('/'));

describe('SetupPage, as an administrator on a new instance', () => {
  it('describes the API, names the service, and ends on the key and a real call', async () => {
    serve();
    const user = userEvent.setup();
    const { container } = renderWithProviders(<SetupPage identity={ADMIN} />);

    await user.type(await screen.findByLabelText('Name'), 'Payments');
    expect(screen.getByText('Its address will be /gateway/payments.')).toBeInTheDocument();
    await user.type(screen.getByLabelText('Base URL'), 'https://api.example.com');
    await user.type(screen.getByLabelText('Secret'), SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);
    await next(user);

    // Nothing is written before "Connect".
    expect(writes()).toEqual([]);
    await user.type(screen.getByLabelText('Name'), 'orders-api');
    await connect(user);

    expect(await screen.findByText('orders-api can now call Payments.')).toHaveFocus();
    expect(calls()).toEqual(['POST /providers', 'POST /credentials', 'POST /applications', 'POST /grants']);
    expect(writes()[0].body).toMatchObject({
      name: 'Payments',
      slug: 'payments',
      baseUrl: 'https://api.example.com',
      enabled: true,
      authType: 'BEARER',
      headerName: null,
      queryParameter: null,
      tokenUrl: null,
      signatureTemplate: null,
      connectionAuthorizationUrl: null,
      graphqlPath: null,
      cacheEnabled: true,
      allowPrivateDestination: false,
    });
    expect(writes()[1].body).toMatchObject({ name: 'payments-secret', providerId: 'p9', authType: 'BEARER', secret: SENTINEL, enabled: true });
    expect(writes()[2].body).toEqual({ name: 'orders-api', description: null, enabled: true, allowedOrigins: [] });
    expect(writes()[3].body).toEqual({ applicationId: 's9', providerId: 'p9', credentialId: 'c9', enabled: true, rateLimitPerMinute: 0, rateLimitBurst: 0 });

    expect(screen.getByText(`${window.location.origin}/gateway/payments`)).toBeInTheDocument();
    expect(screen.getByText('jns_key_shown_once')).toBeInTheDocument();
    expect(screen.getByText(/X-Janus-Api-Key: jns_key_shown_once/)).toBeInTheDocument();
    expect(container.innerHTML).not.toContain(SENTINEL);

    await user.click(screen.getByRole('button', { name: 'Send a test call' }));
    expect(await screen.findByText(/^Payments answered 200 in /)).toBeInTheDocument();
    const probe = fetchMock.mock.calls.find(([path]) => String(path).startsWith('/gateway/'))!;
    expect(probe[0]).toBe('/gateway/payments/');
    expect(probe[1].headers).toEqual({ 'X-Janus-Application-Id': 's9', 'X-Janus-Api-Key': 'jns_key_shown_once' });

    await user.click(screen.getByRole('button', { name: 'Done' }));
    expect(window.location.pathname).toBe('/services/s9');
  });

  it('keeps everything typed, the secret included, across a step back', async () => {
    serve();
    const user = userEvent.setup();
    const { container } = renderWithProviders(<SetupPage identity={ADMIN} />);

    await user.type(await screen.findByLabelText('Name'), 'Payments');
    await user.type(screen.getByLabelText('Base URL'), 'https://api.example.com');
    await user.type(screen.getByLabelText('Secret'), SENTINEL);
    await next(user);
    await user.type(screen.getByLabelText('Name'), 'orders-api');
    await user.click(screen.getByRole('button', { name: 'Back' }));

    expect(screen.getByLabelText('Name')).toHaveValue('Payments');
    expect(screen.getByLabelText('Base URL')).toHaveValue('https://api.example.com');
    expect((screen.getByLabelText('Secret') as HTMLInputElement).value).toBe(SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);

    await next(user);
    expect(screen.getByLabelText('Name')).toHaveValue('orders-api');
    await connect(user);
    await screen.findByText('orders-api can now call Payments.');
    expect(writes()[1].body.secret).toBe(SENTINEL);
  });

  it('says what is missing instead of moving on, and writes nothing', async () => {
    serve();
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={ADMIN} />);
    await screen.findByLabelText('Name');
    await next(user);
    expect(screen.getByText('Use at least 3 letters or digits.')).toBeInTheDocument();
    expect(screen.getByText('Enter a full address, starting with https:// or http://.')).toBeInTheDocument();
    expect(screen.getByText('Enter the secret.')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Connect' })).not.toBeInTheDocument();

    await user.type(screen.getByLabelText('Name'), 'Payments');
    await user.type(screen.getByLabelText('Base URL'), 'https://api.example.com');
    await user.type(screen.getByLabelText('Secret'), 'x');
    await next(user);
    await connect(user);
    expect(screen.getByText('Name the service.')).toBeInTheDocument();
    expect(writes()).toEqual([]);
  });

  it('asks only for what the way of identifying needs', async () => {
    serve({ local: true });
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={ADMIN} />);
    const type = await screen.findByLabelText('How it identifies callers');
    expect(screen.queryByLabelText('Header name')).not.toBeInTheDocument();
    expect(screen.queryByLabelText('Token URL')).not.toBeInTheDocument();

    await user.selectOptions(type, 'No secret');
    expect(document.querySelector('input[type="password"]')).toBeNull();

    await user.selectOptions(type, 'OAuth client');
    expect(screen.getByLabelText('Token URL')).toBeInTheDocument();
    expect(screen.getByLabelText('Client ID and secret')).toHaveAttribute('placeholder', 'client_id:client_secret');

    await user.selectOptions(type, 'Key in a header');
    expect(screen.getByLabelText('Header name')).toHaveValue('X-Api-Key');
    await user.type(screen.getByLabelText('Name'), 'Intranet wiki');
    await user.type(screen.getByLabelText('Base URL'), 'http://wiki.lan:8080');
    await user.click(screen.getByRole('checkbox', { name: 'On the local network' }));
    await user.type(screen.getByLabelText('Secret'), 'k');
    await next(user);
    await user.type(screen.getByLabelText('Name'), 'docs-sync');
    await connect(user);
    await waitFor(() => expect(calls()).toHaveLength(4));
    expect(writes()[0].body).toMatchObject({ slug: 'intranet-wiki', authType: 'API_KEY_HEADER', headerName: 'X-Api-Key', allowPrivateDestination: true, tokenUrl: null });
  });

  it('removes what it created when a later record is refused, and keeps what was typed', async () => {
    serve({}, (url, method) => (method === 'POST' && url.endsWith('/grants') ? answer(400, { detail: 'The API is paused.' }) : undefined));
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={ADMIN} />);
    await user.type(await screen.findByLabelText('Name'), 'Payments');
    await user.type(screen.getByLabelText('Base URL'), 'https://api.example.com');
    await user.type(screen.getByLabelText('Secret'), SENTINEL);
    await next(user);
    await user.type(screen.getByLabelText('Name'), 'orders-api');
    await connect(user);

    expect(await screen.findByRole('alert')).toHaveTextContent('Nothing was created. The API is paused.');
    expect(calls()).toEqual([
      'POST /providers',
      'POST /credentials',
      'POST /applications',
      'POST /grants',
      'DELETE /applications/s9',
      'DELETE /credentials/c9',
      'DELETE /providers/p9',
    ]);
    expect(screen.getByLabelText('Name')).toHaveValue('orders-api');
    expect(screen.queryByText('jns_key_shown_once')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Back' }));
    expect((screen.getByLabelText('Secret') as HTMLInputElement).value).toBe(SENTINEL);
  });
});

describe('SetupPage, from the catalogue', () => {
  const github = provider({ id: 'p2', name: 'GitHub', slug: 'github', baseUrl: 'https://api.github.com' });

  it('lets a user pick only: no new API, and an API that is ready asks nothing', async () => {
    serve({ services: [service()], providers: [provider(), github], secrets: [secret()] });
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={USER} />);

    const list = await screen.findByRole('radiogroup', { name: 'APIs' });
    expect(screen.queryByRole('radio', { name: 'New API' })).not.toBeInTheDocument();
    expect(screen.queryByLabelText('Base URL')).not.toBeInTheDocument();
    expect(within(list).getAllByRole('radio')).toHaveLength(2);

    await user.type(screen.getByRole('searchbox', { name: 'Search the catalogue' }), 'strip{Enter}');
    expect(within(list).getAllByRole('radio')).toHaveLength(1);
    expect(screen.queryByText('Choose an API.')).not.toBeInTheDocument();
    await user.click(screen.getByRole('radio', { name: /Stripe/ }));
    expect(document.querySelector('input[type="password"]')).toBeNull();
    await next(user);

    // The service exists: it keeps its key, and none is issued or shown.
    await user.selectOptions(screen.getByRole('combobox', { name: 'Service' }), 'orders-api');
    expect(screen.queryByLabelText('Name')).not.toBeInTheDocument();
    await connect(user);

    expect(await screen.findByText('orders-api can now call Stripe.')).toBeInTheDocument();
    expect(writes()).toEqual([
      { call: 'POST /grants', body: { applicationId: 's1', providerId: 'p1', credentialId: 'c1', enabled: true, rateLimitPerMinute: 0, rateLimitBurst: 0 } },
    ]);
    expect(screen.getByText(/orders-api keeps its current key/)).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Open the service' })).toHaveAttribute('href', '/services/s1');
    expect(screen.getByText(/X-Janus-Api-Key: \$JANUS_API_KEY/)).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Send a test call' })).not.toBeInTheDocument();
  });

  it('tells a user facing an empty catalogue whom to ask, with nothing to continue', async () => {
    serve();
    renderWithProviders(<SetupPage identity={USER} />);
    expect(await screen.findByText('The catalogue is empty. Ask an administrator to add the API you need.')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Continue' })).not.toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Cancel' })).toHaveAttribute('href', '/overview');
  });

  it('asks for the secret of an API the account holds none for, and saves it with the access', async () => {
    serve({ providers: [github] });
    const user = userEvent.setup();
    const { container } = renderWithProviders(<SetupPage identity={ADMIN} />);

    await user.click(await screen.findByRole('radio', { name: /GitHub/ }));
    await next(user);
    expect(screen.getByText('Enter the secret.')).toBeInTheDocument();
    await user.type(screen.getByLabelText('Secret'), SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);
    await next(user);
    await user.type(screen.getByLabelText('Name'), 'orders-api');
    await connect(user);

    await screen.findByText('orders-api can now call GitHub.');
    expect(calls()).toEqual(['POST /credentials', 'POST /applications', 'POST /grants']);
    expect(writes()[0].body).toMatchObject({ name: 'github-secret', providerId: 'p2', secret: SENTINEL });
    expect(writes()[2].body).toMatchObject({ providerId: 'p2', credentialId: 'c9' });
  });

  it('must choose an API before moving on', async () => {
    serve({ providers: [github] });
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={ADMIN} />);
    await screen.findByRole('radiogroup', { name: 'APIs' });
    await next(user);
    expect(screen.getByRole('alert')).toHaveTextContent('Choose an API.');
  });

  it('does not offer the secret typed for one API to the next one picked', async () => {
    serve({ providers: [github, provider({ id: 'p3', name: 'Linear', slug: 'linear' })] });
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={ADMIN} />);
    await user.click(await screen.findByRole('radio', { name: /GitHub/ }));
    await user.type(screen.getByLabelText('Secret'), SENTINEL);
    await user.click(screen.getByRole('radio', { name: /Linear/ }));
    expect((screen.getByLabelText('Secret') as HTMLInputElement).value).toBe('');
  });

  it('creates the record an open API needs without asking anything', async () => {
    serve({ providers: [provider({ id: 'p4', name: 'Open Data', slug: 'open-data', authType: 'NONE' })], services: [service()] });
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={USER} />);
    await user.click(await screen.findByRole('radio', { name: /Open Data/ }));
    expect(document.querySelector('input[type="password"]')).toBeNull();
    await next(user);
    await user.selectOptions(screen.getByRole('combobox', { name: 'Service' }), 'orders-api');
    await connect(user);
    await waitFor(() => expect(calls()).toEqual(['POST /credentials', 'POST /grants']));
    expect(writes()[0].body).toMatchObject({ name: 'open-data-open', authType: 'NONE', secret: null });
  });

  it('answers the request of an assistant rather than writing a second record', async () => {
    serve(
      { providers: [provider()], secrets: [secret({ status: 'awaiting_secret', requestedAt: '2026-12-18T09:00:00Z' })], services: [service()] },
      (url) => (url.endsWith('/credentials/c1/secret') ? answer(200, secret()) : undefined),
    );
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={USER} />);
    await user.click(await screen.findByRole('radio', { name: /Stripe.*Secret requested/ }));
    await user.type(screen.getByLabelText('Secret'), SENTINEL);
    await next(user);
    await user.selectOptions(screen.getByRole('combobox', { name: 'Service' }), 'orders-api');
    await connect(user);
    await waitFor(() => expect(calls()).toEqual(['POST /credentials/c1/secret', 'POST /grants']));
    expect(writes()[0].body).toEqual({ secret: SENTINEL });
    expect(writes()[1].body).toMatchObject({ credentialId: 'c1' });
  });

  it('writes no second access for a pair that already has one', async () => {
    serve({ providers: [provider()], secrets: [secret()], services: [service()], accesses: [access()] });
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={USER} />);
    await user.click(await screen.findByRole('radio', { name: /Stripe/ }));
    await next(user);
    await user.selectOptions(screen.getByRole('combobox', { name: 'Service' }), 'orders-api');
    await connect(user);
    expect(await screen.findByText('orders-api can now call Stripe.')).toBeInTheDocument();
    expect(writes()).toEqual([]);
  });

  it('refuses a new service named like one that exists', async () => {
    serve({ providers: [provider()], secrets: [secret()], services: [service()] });
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={USER} />);
    await user.click(await screen.findByRole('radio', { name: /Stripe/ }));
    await next(user);
    await user.type(screen.getByLabelText('Name'), 'Orders-API');
    await connect(user);
    expect(screen.getByText('A service already has this name. Choose it in the list.')).toBeInTheDocument();
    expect(writes()).toEqual([]);
  });

  it('sends the reader to sign in for an API that waits for it', async () => {
    const waiting = provider({ connectionAuthorizationUrl: 'https://accounts.stripe.example/authorize' });
    serve({ providers: [waiting], secrets: [secret({ awaitingAuthorization: true, status: 'awaiting_connection' })] }, (url) =>
      url.endsWith('/credentials/c1/authorization') ? answer(200, { authorizationUrl: 'https://accounts.stripe.example/authorize?state=1' }) : undefined,
    );
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={USER} />);
    await user.click(await screen.findByRole('radio', { name: /Stripe.*Waiting for sign-in/ }));
    expect(screen.getByText('Stripe is waiting for you to sign in.')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Sign in at accounts.stripe.example' }));
    await waitFor(() => expect(leaveFor).toHaveBeenCalledWith('https://accounts.stripe.example/authorize?state=1'));
  });

  it('starts on the API and the service the address names', async () => {
    at('/setup?api=p2&service=s1');
    serve({ providers: [provider(), github], secrets: [secret(), secret({ id: 'c2', providerId: 'p2' })], services: [service()] });
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={USER} />);
    expect(await screen.findByRole('radio', { name: /GitHub/ })).toBeChecked();
    await next(user);
    expect(screen.getByRole('combobox', { name: 'Service' })).toHaveValue('s1');
  });
});

describe('SetupPage, the test call and the states', () => {
  async function reachReady(gateway: () => Promise<Response>) {
    serve();
    const inner = fetchMock.getMockImplementation()!;
    fetchMock.mockImplementation((path: string, init?: RequestInit) => (String(path).startsWith('/gateway/') ? gateway() : inner(path, init)));
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={ADMIN} />);
    await user.type(await screen.findByLabelText('Name'), 'Payments');
    await user.type(screen.getByLabelText('Base URL'), 'https://api.example.com');
    await user.type(screen.getByLabelText('Secret'), 'x');
    await next(user);
    await user.type(screen.getByLabelText('Name'), 'orders-api');
    await connect(user);
    await screen.findByText('orders-api can now call Payments.');
    await user.clear(screen.getByLabelText('Path to call'));
    await user.type(screen.getByLabelText('Path to call'), 'v1/ping');
    await user.click(screen.getByRole('button', { name: 'Send a test call' }));
  }

  it('says when Janus itself refused the call, in Janus’s words', async () => {
    await reachReady(() =>
      Promise.resolve({
        ok: false,
        status: 403,
        headers: { get: (name: string) => (name.toLowerCase() === 'content-type' ? 'application/problem+json' : null) },
        json: async () => ({ detail: 'This path is outside what the service may call.' }),
      } as unknown as Response),
    );
    expect(await screen.findByText(/Janus refused the call\. This path is outside what the service may call\./)).toBeInTheDocument();
    expect(fetchMock.mock.calls.find(([path]) => String(path).startsWith('/gateway/'))![0]).toBe('/gateway/payments/v1/ping');
    expect(screen.getByText(/gateway\/payments\/v1\/ping/)).toBeInTheDocument();
  });

  it('tells an API that refused from a call that failed to leave', async () => {
    await reachReady(() => Promise.resolve(answer(401, {})));
    expect(await screen.findByText('The call went through, and Payments answered 401.')).toBeInTheDocument();
  });

  it('says when the gateway did not answer', async () => {
    await reachReady(() => Promise.reject(new TypeError('offline')));
    expect(await screen.findByText('The gateway did not answer.')).toBeInTheDocument();
  });

  it('shows a skeleton while the records load, and a retry when they cannot be read', async () => {
    fetchMock.mockImplementation(() => Promise.resolve(answer(500, {})));
    const user = userEvent.setup();
    renderWithProviders(<SetupPage identity={ADMIN} />);
    expect(screen.getByRole('status', { name: 'Loading' })).toBeInTheDocument();
    expect(await screen.findByRole('alert')).toHaveTextContent('Something went wrong. Retry in a moment.');
    expect(screen.queryByRole('button', { name: 'Continue' })).not.toBeInTheDocument();
    serve();
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByLabelText('Base URL')).toBeInTheDocument();
  });
});
