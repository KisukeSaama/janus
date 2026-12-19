import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';

import { ADMIN, USER, answer, at, renderWithProviders } from '../../test/render';
import { GITHUB, STRIPE, STRIPE_SECRET, ago, backend } from '../../test/fixtures';

import { ApisPage } from './ApisPage';

afterEach(() => at('/'));

const SENTINEL = 'ghp_SENTINEL_never_render_me';
const row = (name: string) => screen.getByText(name).closest('tr') as HTMLElement;

describe('APIs list', () => {
  it('shows a skeleton, then every API with its address, how it authenticates, its secret and who uses it', async () => {
    backend({ secrets: [{ ...STRIPE_SECRET, expiresAt: new Date(Date.now() + 200 * 86_400_000).toISOString() }] });
    renderWithProviders(<ApisPage identity={ADMIN} />);
    expect(screen.getByRole('table', { name: 'APIs' })).toHaveAttribute('aria-busy', 'true');

    const stripe = within(await waitFor(() => row('Stripe')));
    expect(stripe.getByText('/gateway/stripe')).toBeInTheDocument();
    expect(stripe.getByText('Bearer token')).toBeInTheDocument();
    expect(stripe.getByText('Ready')).toBeInTheDocument();
    expect(stripe.getByText(/^expires /)).toBeInTheDocument();
    expect(stripe.getByRole('cell', { name: '1' })).toBeInTheDocument();
    expect(stripe.queryByRole('button', { name: /Add secret/ })).not.toBeInTheDocument();
    // A row with no action of its own shows nothing there, not the dash of a missing value.
    expect(stripe.queryByRole('img', { name: 'None' })).not.toBeInTheDocument();

    const github = within(row('GitHub'));
    expect(github.getByText('Secret missing')).toBeInTheDocument();
    expect(github.getByRole('button', { name: 'Add secret for GitHub' })).toBeInTheDocument();
  });

  it('gives an administrator one primary action, and a user none', async () => {
    backend();
    const view = renderWithProviders(<ApisPage identity={ADMIN} />);
    await screen.findByText('Stripe');
    expect(document.querySelectorAll('.btn-primary')).toHaveLength(1);
    expect(screen.getByRole('button', { name: 'Add an API' })).toBeInTheDocument();
    view.unmount();

    renderWithProviders(<ApisPage identity={USER} />);
    await screen.findByText('Stripe');
    expect(screen.queryByRole('button', { name: 'Add an API' })).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Add secret for GitHub' })).toBeInTheDocument();
  });

  it('narrows by name and by state', async () => {
    backend();
    renderWithProviders(<ApisPage identity={ADMIN} />);
    await screen.findByText('Stripe');
    await userEvent.selectOptions(screen.getByRole('combobox', { name: 'Filter by state' }), 'Secret missing');
    expect(screen.queryByText('Stripe')).not.toBeInTheDocument();
    expect(screen.getByText('GitHub')).toBeInTheDocument();
    await userEvent.type(screen.getByRole('searchbox', { name: 'Search APIs' }), 'stripe');
    expect(screen.getByText('Nothing matches this search.')).toBeInTheDocument();
  });

  it('opens an API from its row', async () => {
    backend();
    at('/apis');
    renderWithProviders(<ApisPage identity={ADMIN} />);
    await userEvent.click(await screen.findByText('Stripe'));
    expect(window.location.pathname).toBe(`/apis/${STRIPE.id}`);
  });

  it('says what to do when there is no API, to an administrator and to a user', async () => {
    backend({ apis: [], secrets: [], accesses: [] });
    const view = renderWithProviders(<ApisPage identity={ADMIN} />);
    expect(await screen.findByText(/Connect a first service to one, or add the API on its own/)).toBeInTheDocument();
    // The guided way first, the bare form second, and one primary action between them.
    expect(screen.getByRole('link', { name: 'Connect a service' })).toHaveAttribute('href', '/setup');
    expect(screen.getAllByRole('button', { name: 'Add an API' })).toHaveLength(1);
    expect(document.querySelectorAll('.btn-primary')).toHaveLength(1);
    view.unmount();
    renderWithProviders(<ApisPage identity={USER} />);
    expect(await screen.findByText(/An administrator adds them/)).toBeInTheDocument();
  });

  it('says plainly that the list could not be loaded, and retries', async () => {
    const server = backend({ failing: ['/providers'] });
    renderWithProviders(<ApisPage identity={ADMIN} />);
    expect(await screen.findByRole('alert')).toHaveTextContent('Something went wrong. Retry in a moment.');
    server.data.failing = [];
    await userEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText('Stripe')).toBeInTheDocument();
  });

  it('adds the secret of a catalogue API from its row, without ever writing it into the markup', async () => {
    const server = backend({}, { 'POST /credentials': () => answer(200, { ...STRIPE_SECRET, id: 'c-github', providerId: GITHUB.id }) });
    const { container } = renderWithProviders(<ApisPage identity={USER} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Add secret for GitHub' }));
    // The row was not opened: the button acts where it is.
    expect(window.location.pathname).toBe('/');

    const dialog = screen.getByRole('dialog', { name: 'Add the secret for GitHub' });
    const field = within(dialog).getByLabelText('API key');
    expect(field).toHaveAttribute('type', 'password');
    expect(field).toHaveAttribute('autocomplete', 'off');
    await userEvent.type(field, SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);
    expect(document.body.innerHTML).not.toContain(SENTINEL);

    await userEvent.click(within(dialog).getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(server.sent).toHaveLength(1));
    expect(server.sent[0]).toMatchObject({
      method: 'POST',
      path: '/credentials',
      body: { name: 'github-secret', providerId: GITHUB.id, authType: 'API_KEY_HEADER', headerName: 'Authorization', secret: SENTINEL, expiresAt: null, enabled: true },
    });
    expect(await screen.findByText('Secret saved')).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain(SENTINEL);
  });

  it('refuses to save an empty secret, and answers a secret an assistant asked for on the record that waits', async () => {
    const requested = { ...STRIPE_SECRET, id: 'c-github', name: 'github', providerId: GITHUB.id, status: 'awaiting_secret' as const, requestedAt: ago(1), requestedBy: 'Claude Code' };
    const server = backend({ secrets: [STRIPE_SECRET, requested] });
    renderWithProviders(<ApisPage identity={USER} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Add secret for GitHub' }));
    expect(within(screen.getByText('GitHub').closest('tr') as HTMLElement).getByText('Secret requested')).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Save' }));
    expect(await screen.findByText('Enter the secret.')).toBeInTheDocument();
    expect(server.sent).toHaveLength(0);

    await userEvent.type(screen.getByLabelText('API key'), SENTINEL);
    await userEvent.click(screen.getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(server.sent).toHaveLength(1));
    expect(server.sent[0]).toMatchObject({ method: 'PUT', path: '/credentials/c-github', body: { name: 'github', secret: SENTINEL, enabled: true } });
  });
});

describe('Add an API', () => {
  const created = { ...GITHUB, id: 'p-new', name: 'Payments API', slug: 'payments-api', baseUrl: 'https://pay.example.com', authType: 'BEARER' as const, headerName: undefined };

  async function open() {
    renderWithProviders(<ApisPage identity={ADMIN} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Add an API' }));
    return within(screen.getByRole('dialog', { name: 'Add an API' }));
  }

  it('asks only for what the chosen authentication needs', async () => {
    backend();
    const form = await open();
    expect(form.queryByLabelText('Header name')).not.toBeInTheDocument();
    expect(form.getByLabelText(/^Token/)).toHaveAttribute('type', 'password');

    await userEvent.selectOptions(form.getByLabelText('Authentication'), 'Key in a header');
    expect(form.getByLabelText('Header name')).toHaveValue('X-Api-Key');
    expect(form.getByLabelText(/^API key/)).toBeInTheDocument();

    await userEvent.selectOptions(form.getByLabelText('Authentication'), 'OAuth client');
    expect(form.getByLabelText('Token URL')).toBeInTheDocument();
    expect(form.queryByLabelText('Header name')).not.toBeInTheDocument();
    expect(form.getByLabelText(/^Client ID and client secret/)).toHaveAttribute('placeholder', 'client_id:client_secret');

    await userEvent.selectOptions(form.getByLabelText('Authentication'), 'Signed requests');
    expect(form.getByLabelText('Text to sign')).toBeInTheDocument();

    await userEvent.selectOptions(form.getByLabelText('Authentication'), 'No secret');
    expect(form.queryByLabelText(/^Token/)).not.toBeInTheDocument();
    expect(document.querySelector('input[type="password"]')).toBeNull();
  });

  it('says what is missing instead of sending a half-described API', async () => {
    const server = backend();
    const form = await open();
    await userEvent.click(form.getByRole('button', { name: 'Add API' }));
    expect(form.getByText('Give the API a name.')).toBeInTheDocument();
    await userEvent.type(form.getByLabelText('Name'), 'Payments API');
    await userEvent.click(form.getByRole('button', { name: 'Add API' }));
    expect(form.getByText('Enter the base URL of the API.')).toBeInTheDocument();
    expect(server.sent).toHaveLength(0);
  });

  it('adds the destination alone when no secret is typed, at an address derived from its name', async () => {
    const server = backend({}, { 'POST /providers': () => answer(200, created) });
    at('/apis');
    const form = await open();
    await userEvent.type(form.getByLabelText('Name'), 'Payments API');
    expect(form.getByLabelText('Gateway address')).toHaveValue('payments-api');
    await userEvent.type(form.getByLabelText('Base URL'), 'https://pay.example.com');
    await userEvent.click(form.getByRole('button', { name: 'Add API' }));

    await waitFor(() => expect(window.location.pathname).toBe('/apis/p-new'));
    expect(server.sent).toHaveLength(1);
    expect(server.sent[0]).toMatchObject({
      method: 'POST',
      path: '/providers',
      body: {
        name: 'Payments API',
        slug: 'payments-api',
        baseUrl: 'https://pay.example.com',
        enabled: true,
        authType: 'BEARER',
        headerName: null,
        cacheEnabled: true,
        graphqlPath: null,
        connectionAuthorizationUrl: null,
        rateLimitPerMinute: 0,
      },
    });
    expect(screen.getByText('API added')).toBeInTheDocument();
  });

  it('stores the secret with the new API, with its expiry, and never writes it into the markup', async () => {
    const server = backend({}, { 'POST /providers': () => answer(200, created), 'POST /credentials': () => answer(200, STRIPE_SECRET) });
    const form = await open();
    await userEvent.type(form.getByLabelText('Name'), 'Payments API');
    await userEvent.type(form.getByLabelText('Base URL'), 'https://pay.example.com');
    await userEvent.type(form.getByLabelText(/^Token/), SENTINEL);
    expect(document.body.innerHTML).not.toContain(SENTINEL);
    await userEvent.type(form.getByLabelText(/^Expires/), '2027-06-30');
    await userEvent.click(form.getByRole('button', { name: 'Add API' }));

    await waitFor(() => expect(server.sent).toHaveLength(2));
    expect(server.sent[1]).toMatchObject({
      method: 'POST',
      path: '/credentials',
      body: { name: 'payments-api-secret', providerId: 'p-new', authType: 'BEARER', secret: SENTINEL, enabled: true },
    });
    expect(new Date((server.sent[1].body as { expiresAt: string }).expiresAt).getFullYear()).toBe(2027);
    expect(document.body.innerHTML).not.toContain(SENTINEL);
  });

  it('sets the advanced options and the sign-in settings from the same panel', async () => {
    const server = backend({ privateDestinations: true }, { 'POST /providers': () => answer(200, created) });
    const form = await open();
    await userEvent.type(form.getByLabelText('Name'), 'Payments API');
    await userEvent.type(form.getByLabelText('Base URL'), 'https://pay.example.com');
    await userEvent.click(form.getByText('Advanced'));
    await userEvent.click(form.getByLabelText('The destination is on the private network'));
    await userEvent.click(form.getByLabelText('People sign in with their own account'));
    expect(await form.findByText('https://janus.example.com/oauth/callback')).toBeInTheDocument();
    await userEvent.type(form.getByLabelText('Sign-in page URL'), 'https://pay.example.com/authorize');
    await userEvent.type(form.getByLabelText('Sign-in token URL'), 'https://pay.example.com/token');
    await userEvent.click(form.getByLabelText('This is a GraphQL API'));
    await userEvent.click(form.getByLabelText('Convert XML answers to JSON'));
    await userEvent.type(form.getByLabelText('Calls per minute'), '120');
    await userEvent.click(form.getByRole('button', { name: 'Add API' }));

    await waitFor(() => expect(server.sent).toHaveLength(1));
    expect(server.sent[0].body).toMatchObject({
      allowPrivateDestination: true,
      connectionAuthorizationUrl: 'https://pay.example.com/authorize',
      connectionTokenUrl: 'https://pay.example.com/token',
      connectionClientAuth: 'BASIC',
      graphqlPath: '/graphql',
      normalizeJson: true,
      rateLimitPerMinute: 120,
    });
  });

  it('takes the destination back when its secret is refused', async () => {
    const server = backend(
      {},
      {
        'POST /providers': () => answer(200, created),
        'POST /credentials': () => answer(400, { detail: 'The vault refused the secret' }),
        'DELETE /providers/p-new': () => answer(204),
      },
    );
    const form = await open();
    await userEvent.type(form.getByLabelText('Name'), 'Payments API');
    await userEvent.type(form.getByLabelText('Base URL'), 'https://pay.example.com');
    await userEvent.type(form.getByLabelText(/^Token/), SENTINEL);
    await userEvent.click(form.getByRole('button', { name: 'Add API' }));

    expect(await form.findByText('The vault refused the secret')).toBeInTheDocument();
    expect(server.sent.map((request) => `${request.method} ${request.path}`)).toEqual(['POST /providers', 'POST /credentials', 'DELETE /providers/p-new']);
    expect(screen.getByRole('dialog', { name: 'Add an API' })).toBeInTheDocument();
  });

  it('writes the record of an open API at once, since it has nothing to type', async () => {
    const open_ = { ...created, authType: 'NONE' as const };
    const server = backend({}, { 'POST /providers': () => answer(200, open_), 'POST /credentials': () => answer(200, STRIPE_SECRET) });
    const form = await open();
    await userEvent.type(form.getByLabelText('Name'), 'Payments API');
    await userEvent.type(form.getByLabelText('Base URL'), 'https://pay.example.com');
    await userEvent.selectOptions(form.getByLabelText('Authentication'), 'No secret');
    await userEvent.click(form.getByRole('button', { name: 'Add API' }));
    await waitFor(() => expect(server.sent).toHaveLength(2));
    expect(server.sent[1].body).toMatchObject({ name: 'payments-api-open', authType: 'NONE', secret: null });
  });
});
