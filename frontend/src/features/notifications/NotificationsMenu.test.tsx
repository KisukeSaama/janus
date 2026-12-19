import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Notification } from '../../api';
import { answer, at, renderWithProviders } from '../../test/render';

import { NotificationsMenu } from './NotificationsMenu';

/**
 * The feed carries deadlines and alerts side by side. Each says how serious it is in words, what it
 * is about, and leads to the one place where it is acted on.
 */

const SOON = new Date(Date.now() + 5 * 86_400_000 + 3_600_000).toISOString();

const ITEMS: Notification[] = [
  { id: 'n1', kind: 'ENROLLMENT_REQUESTED_AGAIN', severity: 'WARN', applicationId: 'a1', applicationName: 'billing-worker', createdAt: '2026-12-19T08:00:00Z' },
  {
    id: 'n2',
    kind: 'ENROLLMENT_DELIVERED',
    severity: 'INFO',
    applicationId: 'a1',
    applicationName: 'billing-worker',
    detail: '203.0.113.7',
    createdAt: '2026-12-19T07:00:00Z',
    readAt: '2026-12-19T07:30:00Z',
  },
  { id: 'n3', kind: 'CREDENTIAL_REQUEST_EXPIRED', severity: 'INFO', credentialName: 'stripe', providerName: 'Stripe', createdAt: '2026-12-19T06:00:00Z' },
  { id: 'n4', kind: 'MCP_GRANT_CEILING', severity: 'INFO', detail: 'Claude Code', createdAt: '2026-12-19T05:00:00Z' },
  {
    id: 'n5',
    kind: 'CREDENTIAL_EXPIRY',
    stage: 'WARNING',
    severity: 'WARN',
    credentialId: 'c9',
    credentialName: 'github',
    providerName: 'GitHub',
    expiresAt: SOON,
    createdAt: '2026-12-19T04:00:00Z',
  },
  { id: 'n6', kind: 'SOMETHING_NEW', severity: 'INFO', createdAt: '2026-12-19T03:00:00Z' },
  { id: 'n7', kind: 'ENROLLMENT_REPLAYED', severity: 'CRITICAL', applicationId: 'a2', applicationName: 'ledger', detail: '198.51.100.4', createdAt: '2026-12-19T02:00:00Z' },
  { id: 'n8', kind: 'constructor', severity: 'unheard-of', createdAt: '2026-12-19T01:00:00Z' },
];

const fetchMock = vi.fn();
let feed: { items: Notification[]; unread: number } | number;

beforeEach(() => {
  feed = { items: ITEMS, unread: 7 };
  fetchMock.mockReset();
  fetchMock.mockImplementation((path: string, init?: RequestInit) => {
    const url = String(path);
    const method = init?.method ?? 'GET';
    if (url.endsWith('/notifications/read')) return Promise.resolve(answer(200, { items: ITEMS.map((i) => ({ ...i, readAt: 'now' })), unread: 0 }));
    if (method === 'DELETE') return Promise.resolve(answer(204));
    if (url.endsWith('/notifications')) return Promise.resolve(typeof feed === 'number' ? answer(feed) : answer(200, feed));
    if (url.endsWith('/credentials')) return Promise.resolve(answer(200, [{ id: 'c9', providerId: 'p-github', providerName: 'GitHub' }]));
    return Promise.resolve(answer(200, []));
  });
  vi.stubGlobal('fetch', fetchMock);
  localStorage.setItem('janus.locale', 'en');
});

afterEach(() => at('/'));

async function open(name: RegExp = /notifications, 7 unread/i) {
  const user = userEvent.setup();
  renderWithProviders(<NotificationsMenu />);
  await user.click(await screen.findByRole('button', { name }));
  return { user, panel: within(screen.getByRole('dialog', { name: 'Notifications' })) };
}

const item = (panel: ReturnType<typeof within>, text: RegExp | string) => within((panel.getByText(text) as HTMLElement).closest('li')!);

describe('NotificationsMenu', () => {
  it('counts the unread on the bell, with the plural the language asks for', async () => {
    feed = { items: [ITEMS[0]], unread: 1 };
    renderWithProviders(<NotificationsMenu />);
    expect(await screen.findByRole('button', { name: 'Notifications, 1 unread' })).toBeInTheDocument();
  });

  it('counts in French too', async () => {
    localStorage.setItem('janus.locale', 'fr');
    feed = { items: ITEMS, unread: 2 };
    renderWithProviders(<NotificationsMenu />);
    expect(await screen.findByRole('button', { name: 'Notifications, 2 non lues' })).toBeInTheDocument();
  });

  it('says what happened and to which object, beside the deadlines', async () => {
    const { panel } = await open();

    expect(await panel.findByText('billing-worker asks for a key again')).toBeInTheDocument();
    expect(panel.getByText('billing-worker collected its key')).toBeInTheDocument();
    expect(panel.getByText('203.0.113.7')).toBeInTheDocument();
    expect(panel.getByText('The secret request for Stripe lapsed')).toBeInTheDocument();
    expect(panel.getByText(/daily limit/i)).toBeInTheDocument();
    expect(panel.getByText(/The secret of GitHub expires in 5 days/)).toBeInTheDocument();
    // A kind this console does not know is said in the server's words.
    expect(panel.getByText('something new')).toBeInTheDocument();
  });

  it('says each item’s severity in words', async () => {
    const { panel } = await open();

    expect(item(panel, /used key code for ledger/i).getByText('Critical')).toBeInTheDocument();
    expect(item(panel, /asks for a key again/i).getByText('Warning')).toBeInTheDocument();
    // The deadline takes its stage's severity; an unknown severity reads as information, and an
    // unknown kind named like something every object has is still only an unknown kind.
    expect(item(panel, /secret of GitHub/i).getByText('Warning')).toBeInTheDocument();
    expect(item(panel, /^constructor$/).getByText('Info')).toBeInTheDocument();
  });

  it('leads each item to the exact place it is acted on', async () => {
    const { panel } = await open();
    await panel.findByText(/asks for a key again/i);

    expect(item(panel, /asks for a key again/i).getByRole('link', { name: 'Review request' })).toHaveAttribute('href', '/enroll');
    expect(item(panel, /collected its key/i).getByRole('link', { name: 'Open service' })).toHaveAttribute('href', '/services/a1');
    expect(item(panel, /used key code for ledger/i).getByRole('link', { name: 'Open service' })).toHaveAttribute('href', '/services/a2');
    expect(item(panel, /daily limit/i).getByRole('link', { name: 'Open assistants' })).toHaveAttribute('href', '/settings/assistants');
    // A secret is replaced on its API's page; one that is gone leads to the list.
    await waitFor(() =>
      expect(item(panel, /secret of GitHub/i).getByRole('link', { name: 'Replace secret' })).toHaveAttribute('href', '/apis/p-github'),
    );
    expect(item(panel, /request for Stripe lapsed/i).getByRole('link', { name: 'Open API' })).toHaveAttribute('href', '/apis');
  });

  it('follows a link without reloading, and closes', async () => {
    const { user, panel } = await open();

    await user.click(await panel.findByRole('link', { name: 'Review request' }));
    expect(window.location.pathname).toBe('/enroll');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('marks everything read only when asked', async () => {
    const { user, panel } = await open();
    await panel.findByText(/asks for a key again/i);
    expect(fetchMock.mock.calls.some(([path]) => String(path).endsWith('/notifications/read'))).toBe(false);

    await user.click(panel.getByRole('button', { name: 'Mark all read' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Notifications' })).toBeInTheDocument());
    const [path, init] = fetchMock.mock.calls.find(([p]) => String(p).endsWith('/notifications/read'))!;
    expect(path).toBe('/api/admin/notifications/read');
    expect(init.method).toBe('POST');
    expect(panel.queryByRole('button', { name: 'Mark all read' })).not.toBeInTheDocument();
  });

  it('dismisses one item', async () => {
    const { user, panel } = await open();

    await user.click(await panel.findByRole('button', { name: /dismiss: billing-worker asks for a key again/i }));
    await waitFor(() => expect(fetchMock.mock.calls.some(([path, init]) => path === '/api/admin/notifications/n1' && init?.method === 'DELETE')).toBe(true));
  });

  it('says so when there is nothing', async () => {
    feed = { items: [], unread: 0 };
    const { panel } = await open(/^notifications$/i);
    expect(await panel.findByText('No notifications')).toBeInTheDocument();
  });

  it('says plainly that the feed could not be loaded, and retries', async () => {
    feed = 500;
    const { user, panel } = await open(/^notifications$/i);

    expect(await panel.findByRole('alert')).toHaveTextContent(/could not be loaded/i);
    feed = { items: [], unread: 0 };
    await user.click(panel.getByRole('button', { name: /retry/i }));
    expect(await panel.findByText('No notifications')).toBeInTheDocument();
  });
});
