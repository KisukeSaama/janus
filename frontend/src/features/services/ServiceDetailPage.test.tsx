import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';

import type { AccessPanelProps } from '../access/AccessPanel';
import { ADMIN, answer, at, renderWithProviders } from '../../test/render';

import { BILLING, ORDERS, ORDERS_STRIPE, REPORTS, ago, backend } from '../../test/fixtures';
import { ServiceDetailPage } from './ServiceDetailPage';

// The panel is another feature's; what this page owes it is to open it with the right ids.
vi.mock('../access/AccessPanel', () => ({
  AccessPanel: ({ open, serviceId, apiId, accessId }: AccessPanelProps) =>
    open ? <div data-testid="access-panel" data-service={serviceId ?? ''} data-api={apiId ?? ''} data-access={accessId ?? ''} /> : null,
}));

afterEach(() => at('/'));

const show = (id = ORDERS.id) => {
  at(`/services/${id}`);
  return renderWithProviders(<ServiceDetailPage identity={ADMIN} id={id} />);
};

const card = (name: string) => within(screen.getByRole('region', { name }));

async function choose(menu: string, item: string) {
  await userEvent.click(screen.getByRole('button', { name: menu }));
  await userEvent.click(await screen.findByRole('menuitem', { name: item }));
}

/** The whole service as a write must restate it, with what the test changed. */
const restated = (changes: object) => ({
  name: ORDERS.name,
  description: ORDERS.description,
  enabled: true,
  allowedOrigins: ORDERS.allowedOrigins,
  ...changes,
});

describe('Service page', () => {
  it('shows the service, the APIs it can call with their secret and limits, its key and its last calls', async () => {
    backend();
    show();
    expect(await screen.findByRole('heading', { level: 1, name: 'orders-api' })).toBeInTheDocument();
    expect(screen.getByText('Active')).toBeInTheDocument();

    const apis = card('APIs it can call');
    const row = within((await apis.findByRole('link', { name: 'Stripe' })).closest('tr') as HTMLElement);
    expect(row.getByText('Ready')).toBeInTheDocument();
    expect(row.getByText('GET, POST · under /v1/charges · 60/min')).toBeInTheDocument();
    expect(apis.getByRole('link', { name: 'Stripe' })).toHaveAttribute('href', '/apis/p-stripe');

    const key = card('Key');
    expect(key.getByText(ORDERS.id)).toBeInTheDocument();
    expect(key.getByText('12 days ago')).toBeInTheDocument();
    expect(key.getByRole('link', { name: 'How a service collects its key' })).toHaveAttribute('href', '/docs');

    expect(card('Allowed origins').getByText('https://shop.example.com')).toBeInTheDocument();

    const activity = card('Recent activity');
    expect(activity.getByText('/gateway/stripe/v1/charges')).toBeInTheDocument();
    expect(activity.getByText('Success · 200')).toBeInTheDocument();
    expect(activity.getByText('84 ms')).toBeInTheDocument();
    expect(activity.getByRole('link', { name: 'Stripe' })).toHaveAttribute('href', '/apis/p-stripe');
    expect(activity.getByRole('link', { name: 'See all activity' })).toHaveAttribute('href', `/activity?service=${ORDERS.id}`);
  });

  it('has one primary action, and it adds an API through the access panel', async () => {
    backend();
    show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    expect(document.querySelectorAll('.btn-primary')).toHaveLength(1);
    await userEvent.click(screen.getByRole('button', { name: 'Add an API' }));
    expect(screen.getByTestId('access-panel')).toHaveAttribute('data-service', ORDERS.id);
    expect(screen.getByTestId('access-panel')).toHaveAttribute('data-access', '');
  });

  it('edits the limits of an access in the same panel', async () => {
    backend();
    show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    await choose('Actions for Stripe', 'Edit limits');
    expect(screen.getByTestId('access-panel')).toHaveAttribute('data-access', ORDERS_STRIPE.id);
  });

  it('pauses an access without lifting its limits', async () => {
    const server = backend();
    show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    await choose('Actions for Stripe', 'Pause');
    await waitFor(() => expect(server.sent).toHaveLength(1));
    expect(server.sent[0]).toEqual({
      method: 'PUT',
      path: `/grants/${ORDERS_STRIPE.id}`,
      body: {
        applicationId: ORDERS.id,
        providerId: 'p-stripe',
        credentialId: 'c-stripe',
        enabled: false,
        rateLimitPerMinute: 60,
        rateLimitBurst: 10,
        pathPrefix: '/v1/charges',
        methods: ['GET', 'POST'],
        allowAccountIdentity: true,
        graphqlOperations: [],
        graphqlRootFields: [],
      },
    });
    expect(await screen.findByText('Access paused')).toBeInTheDocument();
  });

  it('removes an access only once confirmed, with the focus on Cancel', async () => {
    const server = backend({}, { [`DELETE /grants/${ORDERS_STRIPE.id}`]: () => answer(204) });
    show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    await choose('Actions for Stripe', 'Remove');
    const dialog = within(screen.getByRole('dialog', { name: 'Remove this access?' }));
    expect(dialog.getByText('orders-api stops being able to call Stripe at once.')).toBeInTheDocument();
    expect(dialog.getByRole('button', { name: 'Cancel' })).toHaveFocus();
    expect(server.sent).toHaveLength(0);
    await userEvent.click(dialog.getByRole('button', { name: 'Remove access' }));
    await waitFor(() => expect(server.sent).toEqual([{ method: 'DELETE', path: `/grants/${ORDERS_STRIPE.id}`, body: undefined }]));
    expect(await screen.findByText('Access removed')).toBeInTheDocument();
  });

  it('renames the service, keeping everything else it holds', async () => {
    const server = backend();
    show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    await choose('Service actions', 'Rename');
    const dialog = within(screen.getByRole('dialog', { name: 'Rename service' }));
    await userEvent.clear(dialog.getByLabelText('Name'));
    await userEvent.type(dialog.getByLabelText('Name'), 'orders');
    await userEvent.click(dialog.getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(server.sent).toEqual([{ method: 'PUT', path: `/applications/${ORDERS.id}`, body: restated({ name: 'orders' }) }]));
    expect(await screen.findByText('Saved')).toBeInTheDocument();
  });

  it('pauses the service only once confirmed, and resumes it on the click', async () => {
    const server = backend();
    const view = show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    await choose('Service actions', 'Pause');
    const dialog = within(screen.getByRole('dialog', { name: 'Pause orders-api?' }));
    expect(server.sent).toHaveLength(0);
    await userEvent.click(dialog.getByRole('button', { name: 'Pause service' }));
    await waitFor(() => expect(server.sent[0]).toEqual({ method: 'PUT', path: `/applications/${ORDERS.id}`, body: restated({ enabled: false }) }));
    view.unmount();

    const paused = backend({ services: [{ ...ORDERS, enabled: false }] });
    show();
    expect(await screen.findByText('Paused')).toBeInTheDocument();
    await choose('Service actions', 'Resume');
    await waitFor(() => expect(paused.sent[0]?.body).toEqual(restated({ enabled: true })));
  });

  it('rotates the key once confirmed and shows the new one a single time', async () => {
    const server = backend({}, { [`POST /applications/${ORDERS.id}/rotate-key`]: () => answer(200, { application: ORDERS, apiKey: 'jns_live_rotated' }) });
    show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    await userEvent.click(card('Key').getByRole('button', { name: 'Rotate key' }));
    const dialog = within(screen.getByRole('dialog', { name: 'Rotate the key of orders-api?' }));
    expect(dialog.getByText(/stops working at once/)).toBeInTheDocument();
    expect(server.sent).toHaveLength(0);
    await userEvent.click(dialog.getByRole('button', { name: 'Rotate key' }));
    const shown = within(await screen.findByRole('dialog', { name: 'Key for orders-api' }));
    expect(shown.getByText('jns_live_rotated')).toBeInTheDocument();
    await userEvent.click(shown.getByRole('button', { name: 'Done' }));
    expect(screen.queryByText('jns_live_rotated')).not.toBeInTheDocument();
  });

  it('deletes the service once confirmed, stating what stops, then returns to the list', async () => {
    const server = backend({}, { [`DELETE /applications/${ORDERS.id}`]: () => answer(204) });
    show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    await choose('Service actions', 'Delete');
    const dialog = within(screen.getByRole('dialog', { name: 'Delete orders-api?' }));
    expect(dialog.getByText(/its access to 1 API is removed/)).toBeInTheDocument();
    await userEvent.click(dialog.getByRole('button', { name: 'Delete service' }));
    await waitFor(() => expect(server.sent).toEqual([{ method: 'DELETE', path: `/applications/${ORDERS.id}`, body: undefined }]));
    await waitFor(() => expect(window.location.pathname).toBe('/services'));
  });

  it('keeps a confirmation open and says why when the request is refused', async () => {
    backend({}, { [`DELETE /applications/${ORDERS.id}`]: () => answer(409, { detail: 'The service is still in use' }) });
    show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    await choose('Service actions', 'Delete');
    await userEvent.click(screen.getByRole('button', { name: 'Delete service' }));
    expect(await screen.findByText('The service is still in use')).toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: 'Delete orders-api?' })).toBeInTheDocument();
  });

  it('edits the allowed origins in place', async () => {
    const server = backend();
    show();
    await screen.findByRole('button', { name: 'Actions for Stripe' });
    const origins = card('Allowed origins');
    await userEvent.click(origins.getByRole('button', { name: 'Edit' }));
    const field = origins.getByLabelText('Allowed origins');
    expect(field).toHaveValue('https://shop.example.com');
    await userEvent.type(field, '\nhttps://admin.example.com');
    await userEvent.click(origins.getByRole('button', { name: 'Save' }));
    await waitFor(() =>
      expect(server.sent).toEqual([
        { method: 'PUT', path: `/applications/${ORDERS.id}`, body: restated({ allowedOrigins: ['https://shop.example.com', 'https://admin.example.com'] }) },
      ]),
    );
  });

  it('says any origin is allowed when none is listed, and that nothing was called yet', async () => {
    backend({ events: [] });
    show(BILLING.id);
    expect(await screen.findByText('Any origin.')).toBeInTheDocument();
    expect(await card('Recent activity').findByText('No call yet.')).toBeInTheDocument();
    expect(await card('APIs it can call').findByText(/cannot call any API yet/)).toBeInTheDocument();
    expect(screen.getByText('Never seen')).toBeInTheDocument();
  });

  it('offers to approve the key a service asked for, without ever showing its code', async () => {
    backend({
      enrollments: [
        { applicationId: REPORTS.id, applicationName: REPORTS.name, status: 'pending', requestedAt: ago(0.01), expiresAt: ago(-0.01), requesterAddress: '203.0.113.7' },
      ],
    });
    show(REPORTS.id);
    await screen.findByRole('heading', { level: 1, name: 'reports-bot' });
    const key = card('Key');
    expect(await key.findByText(/asked for its key .*, from 203\.0\.113\.7/)).toBeInTheDocument();
    expect(key.getByRole('link', { name: 'Approve key' })).toHaveAttribute('href', '/enroll');
    expect(key.getAllByText('Never')).toHaveLength(2);
    expect(key.queryByText('Issued')).not.toBeInTheDocument();
  });

  it('says a key was approved and is about to be collected, with nothing left to do', async () => {
    backend({
      enrollments: [{ applicationId: REPORTS.id, applicationName: REPORTS.name, status: 'approved', requestedAt: ago(0.01), expiresAt: ago(-0.01), requesterAddress: null }],
    });
    show(REPORTS.id);
    const key = card((await screen.findByRole('heading', { name: 'Key' })).textContent);
    expect(await key.findByText(/Key approved/)).toBeInTheDocument();
    expect(key.queryByRole('link', { name: 'Approve key' })).not.toBeInTheDocument();
  });

  it('says a service without a key asks for one when it starts, when none was asked for', async () => {
    backend();
    show(REPORTS.id);
    await screen.findByRole('heading', { level: 1, name: 'reports-bot' });
    expect(card('Key').getByText(/has no key yet/)).toBeInTheDocument();
    expect(card('Key').queryByRole('link', { name: 'Approve key' })).not.toBeInTheDocument();
  });

  it('says so when the service no longer exists, with the way back', async () => {
    backend();
    show('gone');
    expect(await screen.findByText('This no longer exists.')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Back to the list' })).toHaveAttribute('href', '/services');
  });

  it('says plainly that it could not be loaded, and retries', async () => {
    const server = backend({ failing: ['/applications'] });
    show();
    expect(await screen.findByRole('alert')).toHaveTextContent('Something went wrong. Retry in a moment.');
    server.data.failing = [];
    await userEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByRole('heading', { level: 1, name: 'orders-api' })).toBeInTheDocument();
  });
});
