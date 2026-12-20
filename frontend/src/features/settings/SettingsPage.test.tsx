import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Account, Identity, McpConnection } from '../../api';
import type { SettingsTab } from '../../app/routes';
import { ADMIN, answer, at, renderWithProviders, USER } from '../../test/render';

import { SettingsPage } from './SettingsPage';

/**
 * Settings holds the three things an administrator decides for everybody. What is protected: who
 * may act on which account (the rule the server enforces, said before a button fails), that no
 * password typed here ever reaches the markup, every request body, and that an assistant is only
 * disconnected after the question was answered.
 */

const SUPER: Identity = { id: 'u0', username: 'root-admin', displayName: 'Grace Hopper', role: 'SUPER_ADMIN' };

const account = (over: Partial<Account>): Account => ({
  id: 'u1',
  username: 'ada',
  displayName: 'Ada Lovelace',
  email: 'ada@example.com',
  role: 'ADMIN',
  enabled: true,
  passwordChangedAt: '2026-01-01T00:00:00Z',
  lastSignedInAt: '2026-12-18T09:00:00Z',
  createdAt: '2026-01-01T00:00:00Z',
  ...over,
});

const ACCOUNTS: Account[] = [
  account({ id: 'u0', username: 'root-admin', displayName: 'Grace Hopper', email: 'grace@example.com', role: 'SUPER_ADMIN' }),
  account({}),
  account({ id: 'u2', username: 'bob-martin', displayName: 'Bob Martin', email: 'bob@example.com', role: 'USER', enabled: false, lastSignedInAt: undefined }),
  account({ id: 'u3', username: 'linus-t', displayName: 'Linus T', email: 'linus@example.com', role: 'ADMIN' }),
];

const ASSISTANT: McpConnection = {
  id: 'm1',
  clientName: 'Claude Code',
  createdAt: '2026-09-01T09:00:00Z',
  lastUsedAt: null,
  expiresAt: '2027-03-01T09:00:00Z',
};

const fetchMock = vi.fn();
let accounts: Account[] | number;
let assistants: McpConnection[];

beforeEach(() => {
  accounts = ACCOUNTS;
  assistants = [ASSISTANT];
  fetchMock.mockReset();
  fetchMock.mockImplementation((path: string, init?: RequestInit) => {
    const url = String(path);
    const method = init?.method ?? 'GET';
    if (method === 'GET') {
      if (url.endsWith('/accounts')) return Promise.resolve(typeof accounts === 'number' ? answer(accounts) : answer(200, accounts));
      if (url.endsWith('/mcp/connections')) return Promise.resolve(answer(200, assistants));
      if (url.endsWith('/mcp/server')) return Promise.resolve(answer(200, { url: 'https://janus.example.com/mcp' }));
      if (url.endsWith('/oauth/callback')) return Promise.resolve(answer(200, { url: 'https://janus.example.com/oauth/callback', configured: false }));
      if (url.endsWith('/providers/capabilities')) return Promise.resolve(answer(200, { privateDestinations: true }));
      if (url.endsWith('/settings')) return Promise.resolve(answer(200, { keyRotationDays: 90, updatedAt: '2026-11-01T00:00:00Z' }));
      return Promise.resolve(answer(200, []));
    }
    if (url.includes('/transfer')) return Promise.resolve(answer(200, { services: 2, apis: 1 }));
    if (url.endsWith('/settings')) return Promise.resolve(answer(200, { ...JSON.parse(String(init?.body)), updatedAt: '2026-12-19T00:00:00Z' }));
    if (url.includes('/mcp/connections/')) {
      // Disconnecting removes the row on the server, which the refetch that follows must show.
      assistants = [];
      return Promise.resolve(answer(204));
    }
    if (method === 'DELETE') return Promise.resolve(answer(204));
    return Promise.resolve(answer(200, ACCOUNTS[1]));
  });
  vi.stubGlobal('fetch', fetchMock);
  localStorage.setItem('janus.locale', 'en');
});

afterEach(() => at('/'));

function open(tab: SettingsTab, identity: Identity = ADMIN) {
  at(`/settings/${tab}`);
  return { user: userEvent.setup(), ...renderWithProviders(<SettingsPage identity={identity} tab={tab} />) };
}

const writes = () => fetchMock.mock.calls.filter(([, init]) => (init?.method ?? 'GET') !== 'GET');
const write = (method: string) => writes().find(([, init]) => init?.method === method);
const body = (call: unknown[] | undefined) => JSON.parse(String((call?.[1] as RequestInit).body));
const row = async (name: string) => within((await screen.findByText(name)).closest('tr')!);

describe('Settings: tabs', () => {
  it('shows an administrator every tab and anyone else only their own', async () => {
    const { unmount } = open('accounts');
    expect(screen.getAllByRole('tab').map((tab) => tab.textContent)).toEqual(['Accounts', 'Delegated access', 'Assistants', 'Deployment']);
    unmount();
    fetchMock.mockClear();

    open('accounts', USER);
    expect(screen.getAllByRole('tab').map((tab) => tab.textContent)).toEqual(['Delegated access', 'Assistants']);
    await waitFor(() => expect(window.location.pathname).toBe('/settings/delegations'));
    expect(fetchMock.mock.calls.some(([path]) => String(path).endsWith('/accounts'))).toBe(false);
  });
});

describe('Settings: accounts', () => {
  it('lists who may sign in, with role, last sign-in and state in words', async () => {
    open('accounts');

    const bob = await row('Bob Martin');
    expect(bob.getByText('bob-martin')).toBeInTheDocument();
    expect(bob.getByText('User')).toBeInTheDocument();
    expect(bob.getByText('Never')).toBeInTheDocument();
    expect(bob.getByText('Disabled')).toBeInTheDocument();
    expect((await row('Ada Lovelace')).getByText('You')).toBeInTheDocument();
  });

  it('offers an administrator no action on a peer or on a super administrator, and says why', async () => {
    open('accounts');

    expect((await row('Linus T')).getByText(/managed by a super administrator/i)).toBeInTheDocument();
    expect((await row('Grace Hopper')).queryByRole('button')).not.toBeInTheDocument();
    expect((await row('Bob Martin')).getByRole('button', { name: 'Actions for Bob Martin' })).toBeInTheDocument();
  });

  it('never lets somebody delete their own account, and keeps transfer for a super administrator', async () => {
    const { user } = open('accounts');

    await user.click((await row('Ada Lovelace')).getByRole('button', { name: 'Actions for Ada Lovelace' }));
    expect(screen.getAllByRole('menuitem').map((item) => item.textContent)).toEqual(['Edit']);
    await user.keyboard('{Escape}');

    await user.click((await row('Bob Martin')).getByRole('button', { name: 'Actions for Bob Martin' }));
    expect(screen.getAllByRole('menuitem').map((item) => item.textContent)).toEqual(['Edit', 'Delete']);
  });

  it('never writes a new account’s password into the markup, and sends it once', async () => {
    const SENTINEL = 'Pw_SENTINEL_new1';
    const { user, container } = open('accounts');

    await user.click(await screen.findByRole('button', { name: 'New account' }));
    const form = within(screen.getByRole('dialog', { name: 'New account' }));
    await user.type(form.getByLabelText('Username'), 'charlesbabbage');
    await user.type(form.getByLabelText('Display name'), 'Charles Babbage');
    await user.type(form.getByLabelText('Email'), 'charles@example.com');
    const password = form.getByLabelText('Password');
    expect(password).toHaveAttribute('type', 'password');
    expect(password).toHaveAttribute('autocomplete', 'new-password');
    await user.type(password, SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);
    expect(document.body.innerHTML).not.toContain(SENTINEL);
    // An administrator who is not a super administrator cannot appoint one.
    expect(within(form.getByLabelText('Role')).getAllByRole('option').map((option) => option.textContent)).toEqual(['User', 'Administrator']);

    await user.click(form.getByRole('button', { name: 'Create account' }));

    await waitFor(() => expect(write('POST')).toBeDefined());
    expect(write('POST')?.[0]).toBe('/api/admin/accounts');
    expect(body(write('POST'))).toEqual({
      username: 'charlesbabbage',
      displayName: 'Charles Babbage',
      email: 'charles@example.com',
      role: 'USER',
      password: SENTINEL,
      currentPassword: null,
      enabled: true,
    });
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    expect(document.body.innerHTML).not.toContain(SENTINEL);
    expect(await screen.findByText('Account created.')).toBeInTheDocument();
  });

  it('never writes either password into the markup when somebody changes their own', async () => {
    const CURRENT = 'Pw_SENTINEL_current1';
    const NEXT = 'Pw_SENTINEL_next1';
    const { user } = open('accounts');

    await user.click((await row('Ada Lovelace')).getByRole('button', { name: 'Actions for Ada Lovelace' }));
    await user.click(screen.getByRole('menuitem', { name: 'Edit' }));
    const form = within(screen.getByRole('dialog', { name: 'Edit Ada Lovelace' }));
    expect(form.getByLabelText('Username')).toBeDisabled();
    const current = form.getByLabelText('Current password');
    const next = form.getByLabelText(/^New password/);
    expect(current).toHaveAttribute('autocomplete', 'current-password');
    expect(next).toHaveAttribute('autocomplete', 'new-password');
    await user.type(current, CURRENT);
    await user.type(next, NEXT);
    expect(document.body.innerHTML).not.toContain(CURRENT);
    expect(document.body.innerHTML).not.toContain(NEXT);

    await user.click(form.getByRole('button', { name: 'Save' }));

    await waitFor(() => expect(write('PUT')).toBeDefined());
    expect(write('PUT')?.[0]).toBe('/api/admin/accounts/u1');
    expect(body(write('PUT'))).toMatchObject({ username: 'ada', currentPassword: CURRENT, password: NEXT, enabled: true, role: 'ADMIN' });
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
    expect(document.body.innerHTML).not.toContain(NEXT);
  });

  it('leaves the password alone when an edit types none, and asks no current password for another account', async () => {
    const { user } = open('accounts');

    await user.click(await screen.findByText('Bob Martin'));
    const form = within(screen.getByRole('dialog', { name: 'Edit Bob Martin' }));
    expect(form.queryByLabelText('Current password')).not.toBeInTheDocument();
    await user.click(form.getByRole('checkbox', { name: 'Active' }));
    await user.click(form.getByRole('button', { name: 'Save' }));

    await waitFor(() => expect(write('PUT')).toBeDefined());
    expect(body(write('PUT'))).toMatchObject({ username: 'bob-martin', password: null, currentPassword: null, enabled: true });
  });

  it('keeps the form open and says what the server refused', async () => {
    fetchMock.mockImplementationOnce(() => Promise.resolve(answer(200, ACCOUNTS)));
    const { user } = open('accounts');
    await user.click(await screen.findByText('Bob Martin'));
    fetchMock.mockImplementationOnce(() => Promise.resolve(answer(400, { detail: 'That email is already used by another account' })));
    await user.click(screen.getByRole('button', { name: 'Save' }));

    expect(await screen.findByText('That email is already used by another account')).toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: 'Edit Bob Martin' })).toBeInTheDocument();
  });

  it('deletes an account only after the question, with the focus on Cancel', async () => {
    const { user } = open('accounts');

    await user.click((await row('Bob Martin')).getByRole('button', { name: 'Actions for Bob Martin' }));
    await user.click(screen.getByRole('menuitem', { name: 'Delete' }));
    const dialog = within(screen.getByRole('dialog', { name: 'Delete Bob Martin' }));
    expect(dialog.getByText(/transfer them first/i)).toBeInTheDocument();
    expect(dialog.getByRole('button', { name: 'Cancel' })).toHaveFocus();
    expect(writes()).toHaveLength(0);

    await user.click(dialog.getByRole('button', { name: 'Delete account' }));
    await waitFor(() => expect(write('DELETE')?.[0]).toBe('/api/admin/accounts/u2'));
    expect(await screen.findByText('Account deleted.')).toBeInTheDocument();
  });

  it('lets a super administrator hand one account’s services and APIs to another', async () => {
    const { user } = open('accounts', SUPER);

    await user.click((await row('Bob Martin')).getByRole('button', { name: 'Actions for Bob Martin' }));
    await user.click(screen.getByRole('menuitem', { name: 'Transfer services and APIs' }));
    const dialog = within(screen.getByRole('dialog', { name: 'Transfer from Bob Martin' }));
    const confirm = dialog.getByRole('button', { name: 'Transfer' });
    expect(confirm).toBeDisabled();
    // The account itself is not a destination.
    expect(within(dialog.getByLabelText('To')).queryByRole('option', { name: /Bob Martin/ })).not.toBeInTheDocument();
    await user.selectOptions(dialog.getByLabelText('To'), 'u1');
    await user.click(confirm);

    await waitFor(() => expect(write('POST')?.[0]).toBe('/api/admin/accounts/u2/transfer?to=u1'));
    expect(await screen.findByText('2 services and 1 API transferred.')).toBeInTheDocument();
  });

  it('narrows by name, username or email, and says when nothing matches', async () => {
    const { user } = open('accounts');
    await screen.findByText('Bob Martin');

    await user.type(screen.getByRole('searchbox', { name: 'Search accounts' }), 'grace@');
    expect(screen.getByText('Grace Hopper')).toBeInTheDocument();
    expect(screen.queryByText('Bob Martin')).not.toBeInTheDocument();

    await user.type(screen.getByRole('searchbox', { name: 'Search accounts' }), 'zzz');
    expect(screen.getByText('Nothing matches this search.')).toBeInTheDocument();
  });

  it('shows a skeleton, then says plainly that it could not load, and retries', async () => {
    accounts = 500;
    const { user } = open('accounts');

    expect(screen.getByRole('table', { name: 'Accounts' })).toHaveAttribute('aria-busy', 'true');
    expect(await screen.findByRole('alert')).toHaveTextContent(/something went wrong/i);
    accounts = ACCOUNTS;
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText('Bob Martin')).toBeInTheDocument();
  });
});

describe('Settings: assistants', () => {
  it('says what each assistant may do beyond the defaults, and how it asks for a secret', async () => {
    assistants = [
      { ...ASSISTANT, capabilities: [{ name: 'enroll' }], urlElicitation: true, lastUsedAt: new Date(Date.now() - 2 * 86_400_000).toISOString() },
      { ...ASSISTANT, id: 'm2', clientName: 'Cursor', capabilities: [], urlElicitation: false },
    ];
    open('assistants', USER);

    const claude = await row('Claude Code');
    expect(claude.getByText('Approve keys')).toBeInTheDocument();
    expect(claude.getByText('Opens the page for you')).toBeInTheDocument();
    expect(claude.getByText('2 days ago')).toBeInTheDocument();
    const cursor = await row('Cursor');
    expect(cursor.getByText('Sends you a link')).toBeInTheDocument();
    expect(cursor.getByText('Never')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Connect an assistant' })).toHaveAttribute('href', '/docs/ai');
  });

  it('disconnects an assistant after asking, and the list follows', async () => {
    const { user } = open('assistants', USER);

    await user.click(await screen.findByRole('button', { name: 'Disconnect Claude Code' }));
    // Nothing is written until the question has been answered.
    expect(writes()).toHaveLength(0);
    const dialog = within(screen.getByRole('dialog', { name: 'Disconnect Claude Code' }));
    expect(dialog.getByRole('button', { name: 'Cancel' })).toHaveFocus();
    await user.click(dialog.getByRole('button', { name: 'Disconnect' }));

    await waitFor(() => expect(writes()).toHaveLength(1));
    expect(writes()[0][0]).toBe('/api/admin/mcp/connections/m1');
    expect(writes()[0][1].method).toBe('DELETE');
    expect(await screen.findByText(/no assistant is connected/i)).toBeInTheDocument();
    expect(screen.getByText('Claude Code disconnected.')).toBeInTheDocument();
    // One primary action: the empty state carries it alone.
    expect(screen.getAllByRole('link', { name: 'Connect an assistant' })).toHaveLength(1);
  });
});

describe('Settings: deployment', () => {
  it('turns the key rotation reminder off', async () => {
    const { user } = open('deployment');

    const select = await screen.findByRole('combobox', { name: /flag a service key older than/i });
    expect(select).toHaveValue('90');
    const save = screen.getByRole('button', { name: 'Save' });
    expect(save).toBeDisabled();

    await user.selectOptions(select, '0');
    await user.click(save);

    await waitFor(() => expect(write('PUT')).toBeDefined());
    expect(write('PUT')?.[0]).toBe('/api/admin/settings');
    expect(body(write('PUT'))).toEqual({ keyRotationDays: 0 });
    expect(await screen.findByText('Rotation age saved.')).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled());
  });

  it('shows what this deployment was started with, read-only', async () => {
    open('deployment');

    expect(await screen.findByText('https://janus.example.com/mcp')).toBeInTheDocument();
    expect(screen.getByText('https://janus.example.com/oauth/callback')).toBeInTheDocument();
    expect(screen.getByText('Not configured')).toBeInTheDocument();
    expect(screen.getByText('Allowed')).toBeInTheDocument();
    expect(screen.getByText(`${window.location.origin}/gateway`)).toBeInTheDocument();
  });
});
