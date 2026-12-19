import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Identity } from '../../api';
import { leaveFor } from '../../app/routes';
import type { AccessPanelProps } from '../access/AccessPanel';
import { ADMIN, USER, answer, at, renderWithProviders } from '../../test/render';
import { GITHUB, ORDERS_STRIPE, STRIPE, STRIPE_SECRET, ago, backend } from '../../test/fixtures';

import { ApiDetailPage } from './ApiDetailPage';

vi.mock('../access/AccessPanel', () => ({
  AccessPanel: ({ open, serviceId, apiId, accessId }: AccessPanelProps) =>
    open ? <div data-testid="access-panel" data-service={serviceId ?? ''} data-api={apiId ?? ''} data-access={accessId ?? ''} /> : null,
}));

vi.mock('../../app/routes', async (original) => ({
  ...(await original<typeof import('../../app/routes')>()),
  leaveFor: vi.fn(),
}));

beforeEach(() => vi.mocked(leaveFor).mockReset());
afterEach(() => at('/'));

const SENTINEL = 'sk_live_SENTINEL_never_render_me';

const show = (id = STRIPE.id, identity: Identity = ADMIN) => {
  at(`/apis/${id}`);
  return renderWithProviders(<ApiDetailPage identity={identity} id={id} />);
};
const card = (name: string) => within(screen.getByRole('region', { name }));
const loaded = (name = 'Stripe') => screen.findByRole('heading', { level: 1, name });

/** An API people sign in to with their own account, beside the secret it stores. */
const SPOTIFY = {
  ...STRIPE,
  connectionAuthorizationUrl: 'https://accounts.example.com/authorize',
  connectionTokenUrl: 'https://accounts.example.com/api/token',
  connectionScopes: 'user-read-email',
  connectionClientAuth: 'BASIC' as const,
};

describe('API page', () => {
  it('shows the secret, the destination, the services allowed and the last calls', async () => {
    backend({ secrets: [{ ...STRIPE_SECRET, expiresAt: new Date(Date.now() + 200 * 86_400_000).toISOString() }] });
    show();
    await loaded();
    expect(screen.getAllByText('Ready').length).toBeGreaterThan(0);

    const secret = card('Secret');
    expect(secret.getByText('Bearer token')).toBeInTheDocument();
    expect(secret.getByText('secret/janus/c-stripe')).toBeInTheDocument();
    expect(secret.getByRole('button', { name: 'Replace secret' })).toBeInTheDocument();

    const destination = card('Destination');
    expect(destination.getByText('https://api.stripe.com')).toBeInTheDocument();
    expect(destination.getByText(/\/gateway\/stripe$/)).toBeInTheDocument();

    const services = card('Services allowed');
    const row = within((await services.findByRole('link', { name: 'orders-api' })).closest('tr') as HTMLElement);
    expect(row.getByText('Active')).toBeInTheDocument();
    expect(row.getByText('GET, POST · under /v1/charges · 60/min')).toBeInTheDocument();
    expect(services.getByRole('link', { name: 'orders-api' })).toHaveAttribute('href', '/services/s-orders');

    const activity = card('Recent activity');
    expect(await activity.findByText('/gateway/stripe/v1/charges')).toBeInTheDocument();
    expect(activity.getByRole('link', { name: 'orders-api' })).toHaveAttribute('href', '/services/s-orders');
    expect(activity.getByRole('link', { name: 'See all activity' })).toHaveAttribute('href', `/activity?api=${STRIPE.id}`);
  });

  it('has one primary action: allowing a service once the secret is there, adding the secret while it is missing', async () => {
    backend();
    const view = show();
    await loaded();
    expect(document.querySelectorAll('.btn-primary')).toHaveLength(1);
    expect(screen.getByRole('button', { name: 'Allow a service' })).toHaveClass('btn-primary');
    await userEvent.click(screen.getByRole('button', { name: 'Allow a service' }));
    expect(screen.getByTestId('access-panel')).toHaveAttribute('data-api', STRIPE.id);
    view.unmount();

    show(GITHUB.id);
    await loaded('GitHub');
    expect(document.querySelectorAll('.btn-primary')).toHaveLength(1);
    expect(screen.getByRole('button', { name: 'Add secret' })).toHaveClass('btn-primary');
  });

  it('hides what only an administrator may do', async () => {
    backend();
    show(STRIPE.id, USER);
    await loaded();
    expect(screen.queryByRole('button', { name: 'Edit' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Test' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Delete API' })).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Remove my secret' })).toBeInTheDocument();
  });

  it('replaces the secret without ever writing it into the markup, keeping the record as it was', async () => {
    const server = backend();
    const { container } = show();
    await loaded();
    await userEvent.click(screen.getByRole('button', { name: 'Replace secret' }));
    const dialog = within(screen.getByRole('dialog', { name: 'Replace the secret for Stripe' }));
    const field = dialog.getByLabelText(/^Token/);
    expect(field).toHaveAttribute('type', 'password');
    expect(field).toHaveAttribute('autocomplete', 'off');
    expect(field).toHaveAttribute('data-1p-ignore');
    await userEvent.type(field, SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);
    expect(document.body.innerHTML).not.toContain(SENTINEL);
    await userEvent.click(dialog.getByRole('button', { name: 'Save' }));

    await waitFor(() => expect(server.sent).toHaveLength(1));
    expect(server.sent[0]).toMatchObject({
      method: 'PUT',
      path: '/credentials/c-stripe',
      body: { name: 'stripe-secret', providerId: STRIPE.id, authType: 'BEARER', secret: SENTINEL, expiresAt: null, enabled: true },
    });
    expect((server.sent[0].body as object)).not.toHaveProperty('connectionSecret');
    expect(await screen.findByText('Secret saved')).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain(SENTINEL);
  });

  it('records an expiry date alone, leaving the stored secret untouched', async () => {
    const server = backend();
    show();
    await loaded();
    await userEvent.click(screen.getByRole('button', { name: 'Replace secret' }));
    await userEvent.type(screen.getByLabelText(/^Expires/), '2027-06-30');
    await userEvent.click(screen.getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(server.sent).toHaveLength(1));
    const body = server.sent[0].body as { secret: unknown; expiresAt: string };
    expect(body.secret).toBeNull();
    expect(new Date(body.expiresAt).getFullYear()).toBe(2027);
  });

  it('pauses and resumes the secret without sending a value', async () => {
    const server = backend();
    show();
    await loaded();
    await userEvent.click(card('Secret').getByRole('button', { name: 'Pause' }));
    await waitFor(() => expect(server.sent).toHaveLength(1));
    expect(server.sent[0]).toMatchObject({ method: 'PUT', path: '/credentials/c-stripe', body: { name: 'stripe-secret', secret: null, enabled: false } });
    expect(await screen.findByText('Secret paused')).toBeInTheDocument();
  });

  it('says which assistant asked for a secret that is still missing', async () => {
    backend({
      secrets: [{ ...STRIPE_SECRET, id: 'c-github', providerId: GITHUB.id, status: 'awaiting_secret', requestedAt: ago(2), requestedBy: 'Claude Code', secretRef: undefined }],
    });
    show(GITHUB.id);
    await loaded('GitHub');
    expect(screen.getAllByText('Secret requested').length).toBeGreaterThan(0);
    expect(card('Secret').getByText(/^Claude Code asked for this secret/)).toBeInTheDocument();
    expect(card('Secret').getByRole('button', { name: 'Add secret' })).toBeInTheDocument();
  });

  it('says an open API needs no secret, and offers none to type', async () => {
    backend({ apis: [{ ...STRIPE, authType: 'NONE' }], secrets: [], accesses: [] });
    show();
    await loaded();
    expect(card('Secret').getByText('This API needs no secret.')).toBeInTheDocument();
    expect(card('Secret').queryByRole('button')).not.toBeInTheDocument();
  });

  it('sends the person to sign in at the API, and shows the redirect address to declare there', async () => {
    const server = backend(
      { apis: [SPOTIFY], secrets: [{ ...STRIPE_SECRET, awaitingAuthorization: true, connectionAuthorizationUrl: SPOTIFY.connectionAuthorizationUrl }] },
      { 'POST /credentials/c-stripe/authorization': () => answer(200, { authorizationUrl: 'https://accounts.example.com/authorize?state=abc' }) },
    );
    show();
    await loaded();
    expect(screen.getAllByText('Waiting for sign-in').length).toBeGreaterThan(0);
    const secret = card('Secret');
    expect(await secret.findByText('https://janus.example.com/oauth/callback')).toBeInTheDocument();
    // Signing in is what is owed, so it is the screen's one primary action.
    expect(secret.getByRole('button', { name: 'Sign in at Stripe' })).toHaveClass('btn-primary');
    expect(document.querySelectorAll('.btn-primary')).toHaveLength(1);
    await userEvent.click(secret.getByRole('button', { name: 'Sign in at Stripe' }));
    await waitFor(() => expect(leaveFor).toHaveBeenCalledWith('https://accounts.example.com/authorize?state=abc'));
    expect(server.sent).toEqual([{ method: 'POST', path: '/credentials/c-stripe/authorization', body: {} }]);
  });

  it('names the account signed in, and signs out once confirmed', async () => {
    const server = backend(
      {
        apis: [SPOTIFY],
        secrets: [{ ...STRIPE_SECRET, connectionAuthorizationUrl: SPOTIFY.connectionAuthorizationUrl, authorizedAt: ago(3), authorizedSubject: 'ada@example.com' }],
      },
      { 'DELETE /credentials/c-stripe/authorization': () => answer(204) },
    );
    show();
    await loaded();
    const secret = card('Secret');
    expect(secret.getByText('ada@example.com')).toBeInTheDocument();
    expect(secret.queryByRole('button', { name: 'Sign in at Stripe' })).not.toBeInTheDocument();
    await userEvent.click(secret.getByRole('button', { name: 'Sign out' }));
    const dialog = within(screen.getByRole('dialog', { name: 'Sign out of Stripe?' }));
    expect(server.sent).toHaveLength(0);
    await userEvent.click(dialog.getByRole('button', { name: 'Sign out' }));
    await waitFor(() => expect(server.sent).toEqual([{ method: 'DELETE', path: '/credentials/c-stripe/authorization', body: undefined }]));
    expect(await screen.findByText('Signed out')).toBeInTheDocument();
  });

  it('asks for the sign-in OAuth client in the secret form when the API needs one of its own', async () => {
    const server = backend({ apis: [SPOTIFY], secrets: [{ ...STRIPE_SECRET, awaitingAuthorization: true, connectionAwaitingSecret: true }] });
    show();
    await loaded();
    expect(card('Secret').getByRole('button', { name: 'Sign in at Stripe' })).toBeDisabled();
    await userEvent.click(screen.getByRole('button', { name: 'Replace secret' }));
    await userEvent.type(screen.getByLabelText(/^OAuth client for sign-in/), SENTINEL);
    expect(document.body.innerHTML).not.toContain(SENTINEL);
    await userEvent.click(screen.getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(server.sent).toHaveLength(1));
    expect(server.sent[0].body).toMatchObject({ secret: null, connectionSecret: SENTINEL });
  });

  it('edits the destination, sending back everything the API had', async () => {
    const full = { ...STRIPE, cacheTtlSeconds: 30, rateLimitPerMinute: 600, rateLimitBurst: 50, graphqlPath: '/graphql', graphqlMaxDepth: 8 };
    const server = backend({ apis: [full] });
    show();
    await loaded();
    await userEvent.click(card('Destination').getByRole('button', { name: 'Edit' }));
    const form = within(screen.getByRole('dialog', { name: 'Edit destination' }));
    expect(form.getByLabelText('Gateway address')).toHaveValue('stripe');
    expect(form.getByLabelText('This is a GraphQL API')).toBeChecked();
    await userEvent.clear(form.getByLabelText('Base URL'));
    await userEvent.type(form.getByLabelText('Base URL'), 'https://api.stripe.com/v2');
    await userEvent.click(form.getByLabelText('Accept calls to this API'));
    await userEvent.click(form.getByRole('button', { name: 'Save' }));

    await waitFor(() => expect(server.sent).toHaveLength(1));
    expect(server.sent[0]).toMatchObject({
      method: 'PUT',
      path: `/providers/${STRIPE.id}`,
      body: {
        name: 'Stripe',
        slug: 'stripe',
        baseUrl: 'https://api.stripe.com/v2',
        enabled: false,
        authType: 'BEARER',
        cacheEnabled: true,
        cacheTtlSeconds: 30,
        graphqlPath: '/graphql',
        graphqlMaxDepth: 8,
        rateLimitPerMinute: 600,
        rateLimitBurst: 50,
        connectionAuthorizationUrl: null,
      },
    });
    expect(await screen.findByText('Saved')).toBeInTheDocument();
  });

  it('tests the destination and clears its cache on request', async () => {
    const server = backend(
      {},
      {
        [`POST /providers/${STRIPE.id}/ping`]: () => answer(200, { reachable: true, status: 401, millis: 84, reason: 'ANSWERED' }),
        [`DELETE /providers/${STRIPE.id}/cache`]: () => answer(200, { purged: 3 }),
      },
    );
    show();
    await loaded();
    const destination = card('Destination');
    await userEvent.click(destination.getByRole('button', { name: 'Test' }));
    expect(await destination.findByText('Answered')).toBeInTheDocument();
    expect(destination.getByText(/401 · 84/)).toBeInTheDocument();

    await userEvent.click(destination.getByText('Advanced'));
    await userEvent.click(destination.getByRole('button', { name: 'Clear cached answers' }));
    expect(await screen.findByText('3 cached answers cleared')).toBeInTheDocument();
    expect(server.sent.map((request) => `${request.method} ${request.path}`)).toEqual([`POST /providers/${STRIPE.id}/ping`, `DELETE /providers/${STRIPE.id}/cache`]);
  });

  it('says why a destination did not answer', async () => {
    backend({}, { [`POST /providers/${STRIPE.id}/ping`]: () => answer(200, { reachable: false, status: 0, millis: 5000, reason: 'TIMED_OUT' }) });
    show();
    await loaded();
    await userEvent.click(card('Destination').getByRole('button', { name: 'Test' }));
    expect(await card('Destination').findByText('Timed out')).toBeInTheDocument();
  });

  it('edits the limits of an access from the API side, in the same panel', async () => {
    const server = backend();
    show();
    await loaded();
    await userEvent.click(await screen.findByRole('button', { name: 'Actions for orders-api' }));
    await userEvent.click(await screen.findByRole('menuitem', { name: 'Edit limits' }));
    expect(screen.getByTestId('access-panel')).toHaveAttribute('data-access', ORDERS_STRIPE.id);
    expect(screen.getByTestId('access-panel')).toHaveAttribute('data-api', STRIPE.id);
    expect(server.sent).toHaveLength(0);
  });

  it('removes the account’s secret once confirmed, stating who stops working', async () => {
    const server = backend({}, { 'DELETE /credentials/c-stripe': () => answer(204) });
    show();
    await loaded();
    await screen.findByRole('link', { name: 'orders-api' });
    await userEvent.click(screen.getByRole('button', { name: 'Remove my secret' }));
    const dialog = within(screen.getByRole('dialog', { name: 'Remove your secret for Stripe?' }));
    expect(dialog.getByText(/1 service stops being able to call Stripe/)).toBeInTheDocument();
    expect(dialog.getByRole('button', { name: 'Cancel' })).toHaveFocus();
    expect(server.sent).toHaveLength(0);
    await userEvent.click(dialog.getByRole('button', { name: 'Remove my secret' }));
    await waitFor(() => expect(server.sent).toEqual([{ method: 'DELETE', path: '/credentials/c-stripe', body: undefined }]));
    expect(await screen.findByText('Secret removed')).toBeInTheDocument();
  });

  it('deletes the API for everyone once confirmed, then returns to the list', async () => {
    const server = backend({}, { [`DELETE /providers/${STRIPE.id}`]: () => answer(204) });
    show();
    await loaded();
    await userEvent.click(screen.getByRole('button', { name: 'Delete API' }));
    const dialog = within(screen.getByRole('dialog', { name: 'Delete Stripe?' }));
    expect(dialog.getByText(/Every account loses this API/)).toBeInTheDocument();
    await userEvent.click(dialog.getByRole('button', { name: 'Delete API' }));
    await waitFor(() => expect(server.sent).toEqual([{ method: 'DELETE', path: `/providers/${STRIPE.id}`, body: undefined }]));
    await waitFor(() => expect(window.location.pathname).toBe('/apis'));
  });

  it('says so when the API no longer exists, with the way back', async () => {
    backend();
    show('gone');
    expect(await screen.findByText('This no longer exists.')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Back to the list' })).toHaveAttribute('href', '/apis');
  });

  it('says plainly that it could not be loaded, and retries', async () => {
    const server = backend({ failing: ['/providers'] });
    show();
    expect(await screen.findByRole('alert')).toHaveTextContent('Something went wrong. Retry in a moment.');
    server.data.failing = [];
    await userEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await loaded();
  });
});
