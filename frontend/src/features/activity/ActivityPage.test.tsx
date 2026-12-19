import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Audit } from '../../api';
import { ADMIN, answer, at, renderWithProviders } from '../../test/render';

import { ActivityPage, PAGE_SIZE } from './ActivityPage';

/**
 * Activity is read from one stream, narrowed by the server. What is protected here: the split
 * between calls and changes, the filters living in the address (the service and API pages link to a
 * narrowed view), what the server is asked for, and the drawer that shows what a row had to cut.
 */

const EVENTS: Audit[] = [
  {
    id: 'e1',
    occurredAt: '2026-12-19T10:00:00Z',
    actorType: 'APPLICATION',
    actorId: 's1',
    action: 'GATEWAY_REQUEST',
    outcome: 'SUCCESS',
    providerId: 'p1',
    requestMethod: 'GET',
    requestPath: '/v1/orders',
    statusCode: 200,
    durationMs: 84,
    detail: 'graphql query Orders [orders,customers], HIT, 2 attempts',
    correlationId: 'corr-orders',
  },
  {
    id: 'e2',
    occurredAt: '2026-12-19T09:59:00Z',
    actorType: 'APPLICATION',
    actorId: 's2',
    action: 'GATEWAY_REQUEST',
    outcome: 'DENIED',
    providerId: 'p2',
    requestMethod: 'POST',
    requestPath: '/repos',
    statusCode: 403,
    detail: 'This service has no access to that API',
    correlationId: 'corr-repos',
  },
  {
    id: 'e3',
    occurredAt: '2026-12-19T09:00:00Z',
    actorType: 'ADMIN',
    actorId: 'u1',
    actorLabel: 'ada',
    action: 'APPLICATION_KEY_ROTATED',
    outcome: 'SUCCESS',
    detail: 'billing-worker',
    correlationId: 'corr-rotate',
  },
];

const fetchMock = vi.fn();
let audit: (url: URL) => Response;

const page = (content: Audit[], totalPages = 1) =>
  answer(200, { content, page: 0, size: PAGE_SIZE, totalElements: content.length, totalPages });

/** The server's side of the filters: the screen sends them, it does not apply them. */
function narrowed(url: URL): Audit[] {
  const { searchParams: asked } = url;
  const q = asked.get('q')?.toLowerCase();
  return EVENTS.filter(
    (event) =>
      (asked.get('kind') === 'gateway') === event.action.startsWith('GATEWAY_') &&
      (!asked.get('outcome') || event.outcome === asked.get('outcome')) &&
      (!asked.get('applicationId') || event.actorId === asked.get('applicationId')) &&
      (!asked.get('providerId') || event.providerId === asked.get('providerId')) &&
      (!q || [event.requestPath, event.detail, event.actorLabel].some((value) => value?.toLowerCase().includes(q))),
  );
}

beforeEach(() => {
  audit = (url) => page(narrowed(url));
  fetchMock.mockReset();
  fetchMock.mockImplementation((path: string) => {
    const url = new URL(String(path), 'http://janus.test');
    if (url.pathname.endsWith('/audit-events/export')) {
      return Promise.resolve({ ok: true, status: 200, headers: { get: () => null }, blob: async () => new Blob(['id']) } as unknown as Response);
    }
    if (url.pathname.endsWith('/audit-events')) return Promise.resolve(audit(url));
    if (url.pathname.endsWith('/applications')) {
      return Promise.resolve(
        answer(200, [
          { id: 's1', name: 'billing-worker' },
          { id: 's2', name: 'ci-runner' },
        ]),
      );
    }
    if (url.pathname.endsWith('/providers')) {
      return Promise.resolve(
        answer(200, {
          content: [
            { id: 'p1', name: 'Stripe' },
            { id: 'p2', name: 'GitHub' },
          ],
          totalPages: 1,
        }),
      );
    }
    return Promise.resolve(answer(200, []));
  });
  vi.stubGlobal('fetch', fetchMock);
  localStorage.setItem('janus.locale', 'en');
});

afterEach(() => at('/'));

const auditCalls = () =>
  fetchMock.mock.calls.map(([path]) => new URL(String(path), 'http://janus.test')).filter((url) => url.pathname.endsWith('/audit-events'));

function open(path = '/activity') {
  at(path);
  return { user: userEvent.setup(), ...renderWithProviders(<ActivityPage identity={ADMIN} />) };
}

const table = (name: RegExp) => within(screen.getByRole('table', { name }));

describe('ActivityPage', () => {
  it('lists the calls with the service, the API and the outcome in words, and keeps changes out', async () => {
    open();

    const calls = table(/calls/i);
    const row = (await calls.findByText('/v1/orders')).closest('tr')!;
    expect(within(row).getByText('billing-worker')).toBeInTheDocument();
    expect(within(row).getByText('Stripe')).toBeInTheDocument();
    expect(within(row).getByText('Success · 200')).toBeInTheDocument();
    expect(calls.getByText('Refused · 403')).toBeInTheDocument();
    expect(calls.queryByText(/key rotated/i)).not.toBeInTheDocument();
    // The duration column is always there: a call recorded before durations were shows a dash.
    expect(calls.getByRole('columnheader', { name: /duration/i })).toBeInTheDocument();
    expect(within(row).getByText('84 ms')).toBeInTheDocument();
    expect(within(row).getByRole('link', { name: 'billing-worker' })).toHaveAttribute('href', '/services/s1');
    expect(within(row).getByRole('link', { name: 'Stripe' })).toHaveAttribute('href', '/apis/p1');
  });

  it('shows a skeleton while loading, then an empty sentence when nothing was recorded', async () => {
    audit = () => page([]);
    open();

    expect(screen.getByRole('table', { name: /calls/i })).toHaveAttribute('aria-busy', 'true');
    expect(await screen.findByText(/no call in this period/i)).toBeInTheDocument();
  });

  it('says plainly that it could not load, and retries', async () => {
    audit = () => answer(500, {});
    const { user } = open();

    expect(await screen.findByRole('alert')).toHaveTextContent(/something went wrong/i);
    audit = (url) => page(narrowed(url));
    await user.click(screen.getByRole('button', { name: /retry/i }));
    expect(await screen.findByText('/v1/orders')).toBeInTheDocument();
  });

  it('opens narrowed to the service an address names, and widens when the tag is removed', async () => {
    const { user } = open('/activity?service=s1');

    expect(await screen.findByText('/v1/orders')).toBeInTheDocument();
    expect(screen.queryByText('/repos')).not.toBeInTheDocument();
    expect(screen.getByRole('combobox', { name: 'Service' })).toHaveValue('s1');
    expect(auditCalls().at(-1)!.searchParams.get('applicationId')).toBe('s1');

    await user.click(screen.getByRole('button', { name: /remove filter service: billing-worker/i }));
    expect(window.location.search).toBe('');
    expect(await screen.findByText('/repos')).toBeInTheDocument();
  });

  it('writes the API filter and the search into the address', async () => {
    const { user } = open();
    await screen.findByText('/v1/orders');

    await user.selectOptions(screen.getByRole('combobox', { name: 'API' }), 'p2');
    expect(new URLSearchParams(window.location.search).get('api')).toBe('p2');
    await waitFor(() => expect(screen.queryByText('/v1/orders')).not.toBeInTheDocument());
    expect(auditCalls().at(-1)!.searchParams.get('providerId')).toBe('p2');

    // What is typed reaches the address, and the server, once the typing pauses.
    await user.type(screen.getByRole('searchbox', { name: /search activity/i }), 'zzz');
    await waitFor(() => expect(new URLSearchParams(window.location.search).get('q')).toBe('zzz'));
    expect(auditCalls().at(-1)!.searchParams.get('q')).toBe('zzz');
    expect(await screen.findByText(/nothing matches these filters/i)).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /clear filters/i }));
    expect(window.location.search).toBe('');
  });

  it('asks the server for the outcome and the period chosen', async () => {
    const { user } = open();
    await screen.findByText('/v1/orders');
    const first = auditCalls()[0];
    expect(first.searchParams.get('size')).toBe(String(PAGE_SIZE));
    expect(first.searchParams.get('kind')).toBe('gateway');
    expect(first.searchParams.get('outcome')).toBeNull();
    // Seven days by default.
    expect(Date.now() - Date.parse(first.searchParams.get('from')!)).toBeGreaterThan(6.9 * 86_400_000);

    await user.click(screen.getByRole('radio', { name: 'Refused' }));
    await waitFor(() => expect(auditCalls().at(-1)!.searchParams.get('outcome')).toBe('DENIED'));
    expect(new URLSearchParams(window.location.search).get('outcome')).toBe('DENIED');

    await user.click(within(screen.getByRole('radiogroup', { name: 'Period' })).getByRole('radio', { name: 'All' }));
    await waitFor(() => expect(auditCalls().at(-1)!.searchParams.has('from')).toBe(false));
  });

  it('opens a call’s detail: correlation id, cache, GraphQL operation, attempts', async () => {
    const { user } = open();

    await user.click(await screen.findByText('/v1/orders'));
    const drawer = within(screen.getByRole('dialog', { name: 'Call' }));
    expect(drawer.getByText('corr-orders')).toBeInTheDocument();
    expect(drawer.getByRole('button', { name: /copy the correlation id/i })).toBeInTheDocument();
    expect(drawer.getByText('Served from the cache')).toBeInTheDocument();
    expect(drawer.getByText('query Orders [orders,customers]')).toBeInTheDocument();
    expect(drawer.getByText('Attempts').nextElementSibling).toHaveTextContent('2');
    expect(drawer.getByRole('link', { name: 'billing-worker' })).toHaveAttribute('href', '/services/s1');
    expect(drawer.getByRole('link', { name: 'Stripe' })).toHaveAttribute('href', '/apis/p1');
    expect(new URLSearchParams(window.location.search).get('entry')).toBe('e1');

    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(window.location.search).toBe('');
  });

  it('keeps the administration journal on its own tab: who changed what', async () => {
    const { user } = open();
    await screen.findByText('/v1/orders');

    await user.click(screen.getByRole('tab', { name: 'Journal' }));
    expect(new URLSearchParams(window.location.search).get('tab')).toBe('journal');
    const journal = table(/journal/i);
    const row = (await journal.findByText('Service key rotated')).closest('tr')!;
    expect(auditCalls().at(-1)!.searchParams.get('kind')).toBe('admin');
    expect(within(row).getByText('ada')).toBeInTheDocument();
    expect(within(row).getByText('billing-worker')).toBeInTheDocument();
    expect(journal.queryByText('/v1/orders')).not.toBeInTheDocument();
    // The service and API filters belong to calls.
    expect(screen.queryByRole('combobox', { name: 'Service' })).not.toBeInTheDocument();
  });

  it('pages through the stream', async () => {
    audit = (url) => page(narrowed(url), 3);
    const { user } = open();
    await screen.findByText('/v1/orders');

    await user.click(screen.getByRole('button', { name: /next page/i }));
    await waitFor(() => expect(auditCalls().at(-1)!.searchParams.get('page')).toBe('1'));
    expect(new URLSearchParams(window.location.search).get('page')).toBe('2');
  });

  it('exports the period on screen as a file', async () => {
    vi.stubGlobal('URL', Object.assign(URL, { createObjectURL: vi.fn(() => 'blob:x'), revokeObjectURL: vi.fn() }));
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    audit = () => page(EVENTS);
    const { user } = open('/activity?outcome=ERROR');
    await screen.findByRole('table', { name: /calls/i });
    await waitFor(() => expect(screen.getByRole('button', { name: /export csv/i })).toBeEnabled());

    await user.click(screen.getByRole('button', { name: /export csv/i }));
    await waitFor(() => expect(fetchMock.mock.calls.some(([path]) => /\/audit-events\/export\?.*outcome=ERROR/.test(String(path)) && String(path).includes('kind=gateway'))).toBe(true));
    expect(await screen.findByText(/export downloaded/i)).toBeInTheDocument();
  });
});
