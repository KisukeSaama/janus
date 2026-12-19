import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Notification } from '../../api';
import { I18nProvider } from '../../i18n';
import { NotificationsMenu } from './NotificationsMenu';

/**
 * The feed carries deadlines and onboarding alerts side by side. Each alert says what it means and
 * leads to the one page where it is acted on.
 */

const ITEMS: Notification[] = [
  {
    id: 'n1',
    kind: 'ENROLLMENT_REQUESTED_AGAIN',
    severity: 'WARN',
    applicationId: 'a1',
    applicationName: 'billing-worker',
    createdAt: '2026-12-19T08:00:00Z',
  },
  {
    id: 'n2',
    kind: 'ENROLLMENT_DELIVERED',
    severity: 'INFO',
    applicationId: 'a1',
    applicationName: 'billing-worker',
    detail: '203.0.113.7',
    createdAt: '2026-12-19T07:00:00Z',
  },
  {
    id: 'n3',
    kind: 'CREDENTIAL_REQUEST_EXPIRED',
    severity: 'INFO',
    credentialName: 'stripe',
    providerName: 'Stripe',
    createdAt: '2026-12-19T06:00:00Z',
  },
  {
    id: 'n4',
    kind: 'MCP_GRANT_CEILING',
    severity: 'INFO',
    detail: 'Claude Code',
    createdAt: '2026-12-19T05:00:00Z',
  },
  {
    id: 'n5',
    kind: 'CREDENTIAL_EXPIRY',
    stage: 'WARNING',
    severity: 'WARN',
    credentialId: 'c9',
    credentialName: 'github',
    providerName: 'GitHub',
    expiresAt: '2026-12-24T00:00:00Z',
    createdAt: '2026-12-19T04:00:00Z',
  },
  { id: 'n6', kind: 'SOMETHING_NEW', severity: 'INFO', createdAt: '2026-12-19T03:00:00Z' },
  {
    id: 'n7',
    kind: 'ENROLLMENT_REPLAYED',
    severity: 'CRITICAL',
    applicationId: 'a2',
    applicationName: 'ledger',
    detail: '198.51.100.4',
    createdAt: '2026-12-19T02:00:00Z',
  },
  { id: 'n8', kind: 'constructor', severity: 'unheard-of', createdAt: '2026-12-19T01:00:00Z' },
];

const fetchMock = vi.fn();

beforeEach(() => {
  fetchMock.mockReset();
  fetchMock.mockResolvedValue({
    ok: true,
    status: 200,
    headers: { get: () => null },
    json: async () => ({ items: ITEMS, unread: ITEMS.length }),
  } as unknown as Response);
  vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => window.history.replaceState(null, '', '/'));

function Wrapper({ children }: { children: ReactNode }) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return (
    <QueryClientProvider client={client}>
      <I18nProvider>{children}</I18nProvider>
    </QueryClientProvider>
  );
}

async function open(onNavigate = vi.fn()) {
  const user = userEvent.setup();
  render(<NotificationsMenu onNavigate={onNavigate} />, { wrapper: Wrapper });
  await user.click(await screen.findByRole('button', { name: /notifications.*unread|notifications.*non lues/i }));
  return { user, dialog: screen.getByRole('dialog'), onNavigate };
}

describe('NotificationsMenu', () => {
  it('says what each alert means beside the deadlines it always carried', async () => {
    const { dialog } = await open();

    expect(within(dialog).getByText(/billing-worker asked for a key again|billing-worker a redemandé une clé/i)).toBeInTheDocument();
    expect(within(dialog).getByText(/take its place|prendre sa place/i)).toBeInTheDocument();
    expect(within(dialog).getByText(/billing-worker received its key|billing-worker a reçu sa clé/i)).toBeInTheDocument();
    expect(within(dialog).getByText('203.0.113.7')).toBeInTheDocument();
    expect(within(dialog).getByText(/request for stripe lapsed|demande pour stripe a expiré/i)).toBeInTheDocument();
    expect(within(dialog).getByText(/daily limit|limite quotidienne/i)).toBeInTheDocument();
    // The deadline still reads as one, and an unknown kind in the backend's words.
    expect(within(dialog).getByText('github')).toBeInTheDocument();
    expect(within(dialog).getByText('something new')).toBeInTheDocument();
  });

  it('says each item’s severity in words, in the tone the deadlines already use', async () => {
    const { dialog } = await open();
    const item = (text: RegExp | string) => within(dialog).getByText(text).closest('li')!;

    const replayed = item(/used code for ledger|code déjà utilisé pour ledger/i);
    expect(replayed).toHaveTextContent(/critical|critique/i);
    expect(replayed.querySelector('svg')).toHaveClass('text-bad');

    const again = item(/billing-worker asked for a key again|billing-worker a redemandé une clé/i);
    expect(again).toHaveTextContent(/warning|avertissement/i);
    expect(again.querySelector('svg')).toHaveClass('text-warn');

    // The deadline keeps its stage's tone; an unknown severity reads as information, and an unknown
    // kind named like something every object has is still only an unknown kind.
    expect(item('github').querySelector('svg')).toHaveClass('text-warn');
    expect(item(/^constructor$/i)).toHaveTextContent(/information/i);
  });

  it('names the API beside a credential an alert is about', async () => {
    const { dialog } = await open();

    const lapsed = within(dialog).getByText(/request for stripe lapsed|demande pour stripe a expiré/i).closest('li')!;
    expect(within(lapsed).getByText('Stripe')).toBeInTheDocument();
  });

  it('leads a key request alert to the enrollment page', async () => {
    const { user, dialog } = await open();

    await user.click(within(dialog).getByRole('button', { name: /review a key request|examiner une demande de clé/i }));

    expect(window.location.pathname).toBe('/enroll');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('leads the other alerts to the page that holds their record', async () => {
    const { user, dialog, onNavigate } = await open();

    await user.click(within(dialog).getAllByRole('button', { name: /open your applications|ouvrir vos applications/i })[0]);
    expect(onNavigate).toHaveBeenLastCalledWith('applications');

    await user.click(await screen.findByRole('button', { name: /notifications/i }));
    await user.click(screen.getByRole('button', { name: /open your apis|ouvrir vos api/i }));
    expect(onNavigate).toHaveBeenLastCalledWith('credentials');

    await user.click(await screen.findByRole('button', { name: /notifications/i }));
    await user.click(screen.getByRole('button', { name: /open ai coding|ouvrir codage par ia/i }));
    expect(onNavigate).toHaveBeenLastCalledWith('agents');
  });
});
