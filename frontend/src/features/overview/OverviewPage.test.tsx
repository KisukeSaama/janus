import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Application, Audit, Credential, Grant, Provider } from '../../api';
import { ADMIN, answer, at, renderWithProviders } from '../../test/render';
import { access, page, provider, secret, service } from '../access/fixtures';
import { OverviewPage } from './OverviewPage';

/**
 * Overview answers two questions: what is there, and what needs me. Protected here: the figures,
 * that each row of "To do" leads to the exact place, and the three ways the list can be absent.
 */

const fetchMock = vi.fn();

const event = (over: Partial<Audit> = {}): Audit => ({
  id: Math.random().toString(36).slice(2),
  occurredAt: new Date().toISOString(),
  actorType: 'APPLICATION',
  action: 'GATEWAY_REQUEST',
  outcome: 'SUCCESS',
  correlationId: 'x',
  ...over,
});

type World = {
  services?: Application[];
  providers?: Provider[];
  secrets?: Credential[];
  accesses?: Grant[];
  /** What the journal answers, by the query it was asked. */
  journal?: (query: URLSearchParams) => unknown;
  rotation?: number;
};

function serve({ services = [], providers = [], secrets = [], accesses = [], journal = () => page([]), rotation = 0 }: World) {
  fetchMock.mockImplementation((path: string) => {
    const url = String(path);
    if (url.includes('/applications')) return Promise.resolve(answer(200, services));
    if (url.includes('/providers')) return Promise.resolve(answer(200, page(providers)));
    if (url.includes('/credentials')) return Promise.resolve(answer(200, secrets));
    if (url.includes('/grants')) return Promise.resolve(answer(200, accesses));
    if (url.includes('/settings')) return Promise.resolve(answer(200, { keyRotationDays: rotation, updatedAt: '2026-01-01T00:00:00Z' }));
    if (url.includes('/audit-events')) return Promise.resolve(answer(200, journal(new URL(url, 'http://x').searchParams)));
    return Promise.resolve(answer(200, []));
  });
}

const kpi = (label: string) => screen.getByText(label).parentElement!;

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal('fetch', fetchMock);
  at('/overview');
});
afterEach(() => at('/'));

describe('OverviewPage', () => {
  it('on a brand-new instance, says one sentence and offers the one way to start', async () => {
    serve({});
    renderWithProviders(<OverviewPage identity={ADMIN} />);
    expect(await screen.findByText('Nothing is set up yet. Connect a first service to an API.')).toBeInTheDocument();
    const start = screen.getAllByRole('link', { name: 'Connect a service' });
    expect(start).toHaveLength(1);
    expect(start[0]).toHaveAttribute('href', '/setup');
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('counts services, APIs and the calls of the last day', async () => {
    serve({
      services: [service(), service({ id: 's2', name: 'billing-worker' })],
      providers: [provider()],
      secrets: [secret()],
      accesses: [access()],
      journal: (query) => {
        expect(Date.now() - new Date(query.get('from')!).getTime()).toBeGreaterThanOrEqual(86_400_000);
        return page([event(), event(), event({ outcome: 'DENIED' }), event({ action: 'APPLICATION_UPDATED', actorType: 'USER' })]);
      },
    });
    renderWithProviders(<OverviewPage identity={ADMIN} />);
    await screen.findByText('Nothing to do.');
    expect(within(kpi('Services')).getByText('2')).toBeInTheDocument();
    expect(within(kpi('APIs')).getByText('1')).toBeInTheDocument();
    expect(await within(kpi('Calls, 24 h')).findByText('3')).toBeInTheDocument();
    expect(within(kpi('Failed, 24 h')).getByText('1')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Connect a service' })).toHaveAttribute('href', '/setup');
  });

  it('on a busy day, reads the totals the journal gives', async () => {
    serve({
      services: [service()],
      providers: [provider()],
      secrets: [secret()],
      journal: (query) => ({
        content: [event()],
        page: 0,
        size: 1,
        totalPages: 99,
        totalElements: query.get('outcome') === 'SUCCESS' ? 12_000 : 12_345,
      }),
    });
    renderWithProviders(<OverviewPage identity={ADMIN} />);
    expect(await within(kpi('Calls, 24 h')).findByText('12,345')).toBeInTheDocument();
    expect(within(kpi('Failed, 24 h')).getByText('345')).toBeInTheDocument();
  });

  it('lists what needs a person, most urgent first, each row with its verb and its place', async () => {
    const soon = new Date(Date.now() + 3 * 86_400_000 + 3_600_000).toISOString();
    serve({
      services: [
        service({ apiKeyRotatedAt: new Date(Date.now() - 200 * 86_400_000).toISOString() }),
        service({ id: 's2', name: 'report-bot', createdVia: 'mcp', enrolledAt: null }),
      ],
      providers: [provider(), provider({ id: 'p2', name: 'GitHub', slug: 'github' }), provider({ id: 'p3', name: 'Unused', slug: 'unused' })],
      secrets: [secret({ expiresAt: soon })],
      accesses: [access(), access({ id: 'g2', providerId: 'p2', providerName: 'GitHub' })],
      rotation: 90,
    });
    renderWithProviders(<OverviewPage identity={ADMIN} />);

    await screen.findByText('Secret missing');
    const table = screen.getByRole('table', { name: 'To do' });
    const rows = within(table).getAllByRole('row').slice(1);
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringMatching(/^Secret missing.*GitHub.*API.*Add secret$/),
      expect.stringMatching(/^Waiting to collect its key.*report-bot.*Service.*Approve key$/),
      expect.stringMatching(/^Secret expires in 3 days.*Stripe.*API.*Replace secret$/),
      expect.stringMatching(/^Key issued 6 months ago.*orders-api.*Service.*Rotate key$/),
    ]);
    expect(within(rows[0]).getByRole('link', { name: 'Add secret: GitHub' })).toHaveAttribute('href', '/apis/p2');
    expect(within(rows[1]).getByRole('link', { name: 'Approve key: report-bot' })).toHaveAttribute('href', '/enroll');
    expect(within(rows[3]).getByRole('link', { name: 'Rotate key: orders-api' })).toHaveAttribute('href', '/services/s1');

    await userEvent.setup().click(within(rows[2]).getByText('Stripe'));
    expect(window.location.pathname).toBe('/apis/p1');
  });

  it('says one quiet line when nothing is waiting', async () => {
    serve({ services: [service()], providers: [provider()], secrets: [secret()], accesses: [access()] });
    renderWithProviders(<OverviewPage identity={ADMIN} />);
    expect(await screen.findByText('Nothing to do.')).toBeInTheDocument();
    expect(screen.queryByRole('table')).not.toBeInTheDocument();
  });

  it('shows the shape of the list while it loads', () => {
    fetchMock.mockImplementation(() => new Promise(() => undefined));
    renderWithProviders(<OverviewPage identity={ADMIN} />);
    expect(screen.getByRole('table', { name: 'To do' })).toHaveAttribute('aria-busy', 'true');
  });

  it('says plainly when the records cannot be read, and retries', async () => {
    fetchMock.mockImplementation(() => Promise.resolve(answer(500, {})));
    const user = userEvent.setup();
    renderWithProviders(<OverviewPage identity={ADMIN} />);
    expect(await screen.findByRole('alert')).toHaveTextContent('Something went wrong. Retry in a moment.');
    serve({ services: [service()], providers: [provider()], secrets: [secret()] });
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText('Nothing to do.')).toBeInTheDocument();
  });

  it('leaves the traffic figures as a dash when the journal does not answer', async () => {
    serve({ services: [service()], providers: [provider()], secrets: [secret()], journal: () => undefined });
    fetchMock.mockImplementation(
      ((inner) => (path: string) => (String(path).includes('/audit-events') ? Promise.resolve(answer(500, {})) : inner(path)))(fetchMock.getMockImplementation()!),
    );
    renderWithProviders(<OverviewPage identity={ADMIN} />);
    await screen.findByText('Nothing to do.');
    expect(await within(kpi('Calls, 24 h')).findByText('—')).toBeInTheDocument();
  });
});
