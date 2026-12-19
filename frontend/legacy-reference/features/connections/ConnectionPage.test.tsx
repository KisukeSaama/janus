import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { Identity } from '../../api';
import { I18nProvider } from '../../i18n';
import { ConnectionPage } from './ConnectionPage';

/**
 * The connection's own page, where the secret behind it can be replaced. Only that is tested here:
 * the replacement is typed into the page, and must never be written into its markup.
 */

const IDENTITY: Identity = { id: 'u1', username: 'ada', displayName: 'Ada Lovelace', role: 'USER' };

const APPLICATION = {
  id: 'a1',
  name: 'billing-worker',
  enabled: true,
  allowedOrigins: [],
  apiKeyRotatedAt: '2026-12-01T00:00:00Z',
  createdAt: '2026-12-01T00:00:00Z',
};
const PROVIDER = {
  id: 'p1',
  name: 'Stripe',
  slug: 'stripe',
  baseUrl: 'https://api.stripe.com',
  authType: 'BEARER',
  enabled: true,
  rateLimitPerMinute: 0,
  rateLimitBurst: 0,
  activated: true,
  createdAt: '2026-12-01T00:00:00Z',
};
const CREDENTIAL = {
  id: 'c1',
  name: 'stripe-secret',
  providerId: 'p1',
  providerName: 'Stripe',
  authType: 'BEARER',
  secretRef: 'openbao://janus/credentials/c1',
  enabled: true,
  awaitingAuthorization: false,
  status: 'ready',
  createdAt: '2026-12-01T00:00:00Z',
};
const GRANT = {
  id: 'g1',
  applicationId: 'a1',
  applicationName: 'billing-worker',
  providerId: 'p1',
  providerName: 'Stripe',
  credentialId: 'c1',
  credentialName: 'stripe-secret',
  enabled: true,
  rateLimitPerMinute: 0,
  rateLimitBurst: 0,
  methods: [],
  allowAccountIdentity: false,
  createdAt: '2026-12-01T00:00:00Z',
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

beforeEach(() => {
  vi.stubGlobal(
    'matchMedia',
    vi.fn(() => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() })),
  );
  fetchMock.mockReset();
  fetchMock.mockImplementation((path: string, init?: RequestInit) => {
    const url = String(path);
    if ((init?.method ?? 'GET') !== 'GET') return Promise.resolve(answer(200, CREDENTIAL));
    if (url.startsWith('/api/admin/grants')) return Promise.resolve(answer(200, [GRANT]));
    if (url.startsWith('/api/admin/applications')) return Promise.resolve(answer(200, [APPLICATION]));
    if (url.startsWith('/api/admin/providers')) return Promise.resolve(answer(200, { content: [PROVIDER], totalPages: 1 }));
    if (url.startsWith('/api/admin/credentials')) return Promise.resolve(answer(200, [CREDENTIAL]));
    if (url.startsWith('/api/admin/audit')) return Promise.resolve(answer(200, { content: [], totalPages: 0 }));
    return Promise.resolve(answer(200, {}));
  });
  vi.stubGlobal('fetch', fetchMock);
});

function Wrapper({ children }: { children: ReactNode }) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return (
    <QueryClientProvider client={client}>
      <I18nProvider>{children}</I18nProvider>
    </QueryClientProvider>
  );
}

describe('ConnectionPage', () => {
  it('never writes a replacement secret into the page’s markup, and keeps password managers out', async () => {
    const SENTINEL = 'sk_live_SENTINEL_replace';
    const user = userEvent.setup();
    const { container } = render(<ConnectionPage id="g1" onBack={vi.fn()} onFix={vi.fn()} identity={IDENTITY} />, {
      wrapper: Wrapper,
    });

    await user.click(await screen.findByRole('button', { name: /replace the secret|remplacer le secret/i }));
    const field = screen.getByLabelText(/^new value$|^nouvelle valeur$/i);
    expect(field).toHaveAttribute('type', 'password');
    expect(field).toHaveAttribute('autocomplete', 'off');
    expect(field).toHaveAttribute('data-1p-ignore');
    await user.type(field, SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);
    expect(document.body.innerHTML).not.toContain(SENTINEL);

    await user.click(screen.getByRole('button', { name: /^replace it$|^le remplacer$/i }));

    await waitFor(() => expect(fetchMock.mock.calls.some(([, init]) => init?.method === 'PUT')).toBe(true));
    const write = fetchMock.mock.calls.find(([, init]) => init?.method === 'PUT');
    expect(String(write?.[0])).toBe('/api/admin/credentials/c1');
    expect(JSON.parse(String(write?.[1].body))).toMatchObject({ secret: SENTINEL });
    await waitFor(() => expect(screen.queryByLabelText(/^new value$|^nouvelle valeur$/i)).not.toBeInTheDocument());
    expect(document.body.innerHTML).not.toContain(SENTINEL);
  });
});
