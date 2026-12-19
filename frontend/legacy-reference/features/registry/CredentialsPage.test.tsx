import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Identity } from '../../api';
import { I18nProvider } from '../../i18n';
import { CredentialsPage } from './CredentialsPage';

/**
 * A credential an assistant asked for is a row like any other, except that it is waiting for a
 * person — and the row says so, and offers the page that ends the wait.
 */

const IDENTITY: Identity = { id: 'u1', username: 'ada', displayName: 'Ada Lovelace', role: 'USER' };

const PROVIDERS = [
  { id: 'p1', name: 'Stripe', slug: 'stripe', baseUrl: 'https://api.stripe.com', authType: 'BEARER', enabled: true },
  { id: 'p2', name: 'Spotify', slug: 'spotify', baseUrl: 'https://api.spotify.com', authType: 'BEARER', enabled: true },
  { id: 'p3', name: 'Twitch', slug: 'twitch', baseUrl: 'https://api.twitch.tv', authType: 'BEARER', enabled: true },
  { id: 'p4', name: 'GitHub', slug: 'github', baseUrl: 'https://api.github.com', authType: 'BEARER', enabled: true },
  { id: 'p5', name: 'Notion', slug: 'notion', baseUrl: 'https://api.notion.com', authType: 'BEARER', enabled: true },
];

const CREDENTIALS = [
  { id: 'c1', name: 'stripe', providerId: 'p1', authType: 'BEARER', enabled: true, status: 'awaiting_secret' },
  { id: 'c2', name: 'spotify', providerId: 'p2', authType: 'BEARER', enabled: true, status: 'awaiting_connection' },
  { id: 'c3', name: 'twitch', providerId: 'p3', authType: 'BEARER', enabled: true, status: 'expired' },
  { id: 'c4', name: 'github', providerId: 'p4', authType: 'BEARER', enabled: true, status: 'ready' },
];

const fetchMock = vi.fn();

function answer(status: number, body: unknown = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: () => null },
    json: async () => body,
  } as unknown as Response;
}

beforeEach(() => {
  vi.stubGlobal(
    'matchMedia',
    vi.fn(() => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() })),
  );
  fetchMock.mockReset();
  fetchMock.mockImplementation((path: string, init?: RequestInit) => {
    const url = String(path);
    if ((init?.method ?? 'GET') !== 'GET') return Promise.resolve(answer(200, { ...CREDENTIALS[3], id: 'c-new' }));
    if (url.includes('/providers')) {
      return Promise.resolve(answer(200, { content: PROVIDERS, page: 0, size: 20, totalElements: 5, totalPages: 1 }));
    }
    if (url.includes('/credentials')) return Promise.resolve(answer(200, CREDENTIALS));
    return Promise.resolve(answer(200, []));
  });
  vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => window.history.replaceState(null, '', '/'));

function Wrapper({ children }: { children: ReactNode }) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return (
    <QueryClientProvider client={client}>
      <I18nProvider>{children}</I18nProvider>
    </QueryClientProvider>
  );
}

describe('CredentialsPage', () => {
  it('names what each requested credential is waiting for', async () => {
    render(<CredentialsPage identity={IDENTITY} />, { wrapper: Wrapper });

    expect(await screen.findByText(/^awaiting secret$|^secret attendu$/i)).toBeInTheDocument();
    expect(screen.getByText(/^awaiting connection$|^connexion attendue$/i)).toBeInTheDocument();
    expect(screen.getByText(/^request expired$|^demande expirée$/i)).toBeInTheDocument();
    // A ready credential reads as it always did.
    expect(screen.getByText(/^active$/i)).toBeInTheDocument();
  });

  it('offers the provide page as the row’s verb while a request waits', async () => {
    const user = userEvent.setup();
    render(<CredentialsPage identity={IDENTITY} />, { wrapper: Wrapper });

    await user.click(await screen.findByRole('button', { name: /^(provide|fournir)\s*stripe$/i }));
    expect(window.location.pathname).toBe('/credentials/c1/provide');

    await user.click(screen.getByRole('button', { name: /^(connect|connecter)\s*spotify$/i }));
    expect(window.location.pathname).toBe('/credentials/c2/provide');

    // Nothing to provide once a request has lapsed, nor once it is ready.
    expect(screen.queryByRole('button', { name: /^(provide|fournir)\s*twitch$/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^(provide|fournir)\s*github$/i })).not.toBeInTheDocument();
  });

  it('never writes a new value into the page’s markup, and keeps password managers out', async () => {
    const SENTINEL = 'ntn_SENTINEL_activate';
    const user = userEvent.setup();
    const { container } = render(<CredentialsPage identity={IDENTITY} />, { wrapper: Wrapper });

    await user.click(await screen.findByRole('button', { name: /^(activate|activer)\s*notion$/i }));
    const field = screen.getByLabelText(/the secret itself|le secret lui-même/i);
    expect(field).toHaveAttribute('type', 'password');
    expect(field).toHaveAttribute('autocomplete', 'off');
    expect(field).toHaveAttribute('data-1p-ignore');
    await user.type(field, SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);
    expect(document.body.innerHTML).not.toContain(SENTINEL);

    await user.click(screen.getByRole('button', { name: /^(activate|activer)$/i }));

    await waitFor(() => expect(screen.queryByLabelText(/the secret itself|le secret lui-même/i)).not.toBeInTheDocument());
    const write = fetchMock.mock.calls.find(([, init]) => init?.method === 'POST');
    expect(JSON.parse(String(write?.[1].body))).toMatchObject({ providerId: 'p5', secret: SENTINEL });
    expect(document.body.innerHTML).not.toContain(SENTINEL);
  });

  it('never writes a replacement value into the page’s markup either', async () => {
    const SENTINEL = 'ghp_SENTINEL_replace';
    const user = userEvent.setup();
    render(<CredentialsPage identity={IDENTITY} />, { wrapper: Wrapper });

    await user.click(await screen.findByRole('button', { name: /^credentials\s*github$/i }));
    await user.type(screen.getByLabelText(/replacement value|nouvelle valeur/i), SENTINEL);
    expect(document.body.innerHTML).not.toContain(SENTINEL);

    await user.click(screen.getByRole('button', { name: /save changes|enregistrer/i }));

    await waitFor(() => expect(fetchMock.mock.calls.some(([, init]) => init?.method === 'PUT')).toBe(true));
    const write = fetchMock.mock.calls.find(([, init]) => init?.method === 'PUT');
    expect(String(write?.[0])).toBe('/api/admin/credentials/c4');
    expect(JSON.parse(String(write?.[1].body))).toMatchObject({ secret: SENTINEL });
    expect(document.body.innerHTML).not.toContain(SENTINEL);
  });
});
