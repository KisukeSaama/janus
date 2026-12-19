import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Credential, Identity } from '../../api';
import { leaveFor } from '../../app/routes';
import { I18nProvider } from '../../i18n';
import { ThemeProvider } from '../../theme';
import { ProvidePage } from './ProvidePage';

/**
 * The page an assistant's link leads to. The value typed here is the one thing in the whole flow the
 * assistant must never see, so beyond storing it the page is tested for never rendering it again.
 */

vi.mock('../../app/routes', async (original) => ({
  ...(await original<typeof import('../../app/routes')>()),
  leaveFor: vi.fn(),
}));

const IDENTITY: Identity = { id: 'u1', username: 'ada', displayName: 'Ada Lovelace', role: 'USER' };
const SENTINEL = 'sk_live_SENTINEL_never_render_me';

const REQUESTED: Credential = {
  id: 'c1',
  name: 'stripe',
  providerId: 'p1',
  providerName: 'Stripe',
  authType: 'BEARER',
  enabled: true,
  awaitingAuthorization: false,
  status: 'awaiting_secret',
  requestedAt: '2026-12-18T09:00:00Z',
  requestExpiresAt: new Date(Date.now() + 6 * 86_400_000 + 3_600_000).toISOString(),
  requestedBy: 'Claude Code',
  createdAt: '2026-12-18T09:00:00Z',
};

const fetchMock = vi.fn();

function answer(status: number, body: unknown = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: () => null },
    json: async () => body,
  } as unknown as Response;
}

/** The read answers with `record`; the secret answers with the credential made ready. */
function serve(record: Partial<Credential> | number, write: (url: string) => Response = () =>
  answer(200, { ...REQUESTED, status: 'ready', requestedAt: null, requestExpiresAt: null })) {
  fetchMock.mockImplementation((path: string, init?: RequestInit) => {
    const url = String(path);
    if ((init?.method ?? 'GET') !== 'GET') return Promise.resolve(write(url));
    if (typeof record === 'number') return Promise.resolve(answer(record, { detail: 'Not found' }));
    return Promise.resolve(answer(200, { ...REQUESTED, ...record }));
  });
}

beforeEach(() => {
  vi.mocked(leaveFor).mockReset();
  fetchMock.mockReset();
  vi.stubGlobal('fetch', fetchMock);
  window.history.replaceState(null, '', '/credentials/c1/provide');
});

afterEach(() => window.history.replaceState(null, '', '/'));

function Wrapper({ children }: { children: ReactNode }) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return (
    <QueryClientProvider client={client}>
      <ThemeProvider>
        <I18nProvider>{children}</I18nProvider>
      </ThemeProvider>
    </QueryClientProvider>
  );
}

const renderPage = () => render(<ProvidePage identity={IDENTITY} credentialId="c1" />, { wrapper: Wrapper });
const writes = () => fetchMock.mock.calls.filter(([, init]) => (init?.method ?? 'GET') !== 'GET');

describe('ProvidePage', () => {
  it('says which API, who asked and until when, before asking for anything', async () => {
    serve({});
    renderPage();

    expect(await screen.findByRole('heading', { name: /stripe/i })).toBeInTheDocument();
    expect(screen.getByText('“Claude Code”')).toBeInTheDocument();
    expect(screen.getByText('stripe')).toBeInTheDocument();
    expect(screen.getByText(/in \d+ days|dans \d+ jours/i)).toBeInTheDocument();
    expect(fetchMock.mock.calls[0][0]).toBe('/api/admin/credentials/c1');
  });

  it('takes the secret in a field that never shows it and offers nothing to autofill', async () => {
    serve({});
    renderPage();

    const field = await screen.findByLabelText(/secret itself|secret lui-même/i);
    expect(field).toHaveAttribute('type', 'password');
    expect(field).toHaveAttribute('autocomplete', 'off');
    expect(field).toHaveAttribute('spellcheck', 'false');
    expect(field.closest('form')).toHaveAttribute('autocomplete', 'off');
  });

  it('stores the secret, clears it, and never renders it again', async () => {
    serve({});
    const user = userEvent.setup();
    renderPage();

    await user.type(await screen.findByLabelText(/secret itself|secret lui-même/i), SENTINEL);
    await user.click(screen.getByRole('button', { name: /store in openbao|enregistrer dans openbao/i }));

    expect(await screen.findByRole('heading', { name: /has its secret|a son secret/i })).toBeInTheDocument();
    expect(writes().map(([path, init]) => [String(path), init.method, JSON.parse(String(init.body))])).toEqual([
      ['/api/admin/credentials/c1/secret', 'POST', { secret: SENTINEL }],
    ]);
    // Gone from the page: no field still holding it, and no line that quotes it.
    expect(screen.queryByLabelText(/secret itself|secret lui-même/i)).not.toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain(SENTINEL);
    expect(document.body.textContent).not.toContain(SENTINEL);
  });

  it('keeps a refused value only in its field, and says why it was refused', async () => {
    serve({}, () => answer(400, { detail: 'The value is not in the expected format' }));
    const user = userEvent.setup();
    renderPage();

    await user.type(await screen.findByLabelText(/secret itself|secret lui-même/i), SENTINEL);
    await user.click(screen.getByRole('button', { name: /store in openbao|enregistrer dans openbao/i }));

    expect(await screen.findByRole('alert')).toHaveTextContent('The value is not in the expected format');
    // Kept in the field to be corrected — as the field's own state, not as markup.
    expect(screen.getByLabelText(/secret itself|secret lui-même/i)).toHaveValue(SENTINEL);
    expect(document.body.innerHTML).not.toContain(SENTINEL);
  });

  it('asks for the pair a strategy needs in the shape it needs it', async () => {
    serve({ authType: 'OAUTH2_CLIENT_CREDENTIALS' });
    renderPage();

    const field = await screen.findByLabelText(/client id and client secret|identifiant client/i);
    expect(field).toHaveAttribute('placeholder', 'client_id:client_secret');
  });

  it('starts the account connection for a credential that needs one, and leaves for the provider', async () => {
    serve({ status: 'awaiting_connection', awaitingAuthorization: true }, () =>
      answer(200, { authorizationUrl: 'https://connect.stripe.example/authorize?state=s' }),
    );
    const user = userEvent.setup();
    renderPage();

    expect(screen.queryByLabelText(/secret/i)).not.toBeInTheDocument();
    await user.click(await screen.findByRole('button', { name: /connect at stripe|se connecter chez stripe/i }));

    await waitFor(() => expect(leaveFor).toHaveBeenCalledWith('https://connect.stripe.example/authorize?state=s'));
    expect(writes().map(([path]) => String(path))).toEqual(['/api/admin/credentials/c1/authorization']);
  });

  it('says a request has expired, and offers nothing to type into', async () => {
    serve({ status: 'expired' });
    renderPage();

    expect(await screen.findByRole('heading', { name: /expired|expiré/i })).toBeInTheDocument();
    expect(screen.queryByRole('textbox')).not.toBeInTheDocument();
    expect(document.querySelector('input')).toBeNull();
  });

  it('says there is nothing left to do once the credential is ready', async () => {
    serve({ status: 'ready' });
    renderPage();

    expect(await screen.findByRole('heading', { name: /already has its secret|a déjà son secret/i })).toBeInTheDocument();
    expect(document.querySelector('input')).toBeNull();
  });

  it('treats an unknown or somebody else’s request as one that does not exist', async () => {
    serve(404);
    renderPage();

    expect(await screen.findByRole('heading', { name: /nothing to provide|rien à fournir/i })).toBeInTheDocument();
    expect(screen.getByText(/another account|un autre compte/i)).toBeInTheDocument();
  });

  it('offers to try again when the request could not be read for another reason', async () => {
    serve(500);
    const user = userEvent.setup();
    renderPage();

    expect(await screen.findByRole('alert')).toBeInTheDocument();
    serve({});
    await user.click(screen.getByRole('button', { name: /try again|réessayer/i }));
    expect(await screen.findByLabelText(/secret itself|secret lui-même/i)).toBeInTheDocument();
  });
});
