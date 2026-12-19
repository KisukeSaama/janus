import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { Account, Identity } from '../../api';
import { I18nProvider } from '../../i18n';
import { AccountsPage } from './AccountsPage';

/**
 * Passwords are typed here for somebody else's account and for one's own. Password managers are
 * welcome on both — they are this site's passwords — but what is typed must never reach the markup.
 */

const IDENTITY: Identity = { id: 'u1', username: 'adalovelace', displayName: 'Ada Lovelace', role: 'SUPER_ADMIN' };

const ACCOUNTS: Account[] = [
  {
    id: 'u1',
    username: 'adalovelace',
    displayName: 'Ada Lovelace',
    email: 'ada@example.com',
    role: 'SUPER_ADMIN',
    enabled: true,
    passwordChangedAt: '2026-01-01T00:00:00Z',
    createdAt: '2026-01-01T00:00:00Z',
  },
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
  fetchMock.mockImplementation((_: string, init?: RequestInit) =>
    Promise.resolve((init?.method ?? 'GET') === 'GET' ? answer(200, ACCOUNTS) : answer(200, ACCOUNTS[0])),
  );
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

const renderPage = () => render(<AccountsPage identity={IDENTITY} />, { wrapper: Wrapper });
const write = (method: string) => fetchMock.mock.calls.find(([, init]) => init?.method === method);

describe('AccountsPage', () => {
  it('never writes a new account’s password into the markup', async () => {
    const SENTINEL = 'Pw_SENTINEL_new1';
    const user = userEvent.setup();
    const { container } = renderPage();

    await user.click((await screen.findAllByRole('button', { name: /add an account|ajouter un compte/i }))[0]);
    await user.type(screen.getByLabelText(/^username$|^identifiant$/i), 'charlesbabbage');
    await user.type(screen.getByLabelText(/display name|nom affiché/i), 'Charles Babbage');
    await user.type(screen.getByLabelText(/^email$|adresse e-mail/i), 'charles@example.com');
    const password = screen.getByLabelText(/^password$|^mot de passe$/i);
    expect(password).toHaveAttribute('type', 'password');
    expect(password).toHaveAttribute('autocomplete', 'new-password');
    await user.type(password, SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);

    await user.click(screen.getByRole('button', { name: /create the account|créer le compte/i }));

    await waitFor(() => expect(write('POST')).toBeDefined());
    expect(JSON.parse(String(write('POST')?.[1].body))).toMatchObject({ username: 'charlesbabbage', password: SENTINEL });
    await waitFor(() => expect(screen.queryByLabelText(/^password$|^mot de passe$/i)).not.toBeInTheDocument());
    expect(document.body.innerHTML).not.toContain(SENTINEL);
  });

  it('never writes either password into the markup when somebody changes their own', async () => {
    const CURRENT = 'Pw_SENTINEL_current1';
    const NEXT = 'Pw_SENTINEL_next1';
    const user = userEvent.setup();
    const { container } = renderPage();

    await user.click(await screen.findByRole('button', { name: /^(edit|modifier)\s*ada lovelace$/i }));
    const current = screen.getByLabelText(/current password|mot de passe actuel/i);
    const next = screen.getByLabelText(/new password|nouveau mot de passe/i);
    expect(current).toHaveAttribute('autocomplete', 'current-password');
    expect(next).toHaveAttribute('autocomplete', 'new-password');
    await user.type(current, CURRENT);
    await user.type(next, NEXT);
    expect(container.innerHTML).not.toContain(CURRENT);
    expect(container.innerHTML).not.toContain(NEXT);

    await user.click(screen.getByRole('button', { name: /save changes|enregistrer/i }));

    await waitFor(() => expect(write('PUT')).toBeDefined());
    expect(JSON.parse(String(write('PUT')?.[1].body))).toMatchObject({ currentPassword: CURRENT, password: NEXT });
    await waitFor(() => expect(screen.queryByLabelText(/current password|mot de passe actuel/i)).not.toBeInTheDocument());
    expect(document.body.innerHTML).not.toContain(NEXT);
  });
});
