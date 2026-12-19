import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { Enrollment, Identity } from '../../api';
import { I18nProvider } from '../../i18n';
import { ThemeProvider } from '../../theme';
import { EnrollPage } from './EnrollPage';

/**
 * A service asking for its key. The page is the one place a person can be tricked into approving a
 * code somebody else started, so beyond approving and denying it is tested for what it says about a
 * request that looks like a takeover or a race.
 */

const IDENTITY: Identity = { id: 'u1', username: 'ada', displayName: 'Ada Lovelace', role: 'USER' };

const PENDING: Enrollment = {
  id: 'e1',
  applicationId: '6f1c2d3e-0000-4000-8000-000000000001',
  applicationName: 'billing-worker',
  status: 'pending',
  requestedAt: new Date(Date.now() - 60_000).toISOString(),
  expiresAt: new Date(Date.now() + 14 * 60_000).toISOString(),
  requesterAddress: '203.0.113.7',
  requesterAgent: 'billing-worker/1.4 reqwest/0.12',
  otherPending: 0,
  alreadyEnrolled: false,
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

/** The read answers with `record` (or a status); writes answer with `write`. */
function serve(record: Partial<Enrollment> | number, write = () => answer(204)) {
  fetchMock.mockImplementation((_: string, init?: RequestInit) => {
    if ((init?.method ?? 'GET') !== 'GET') return Promise.resolve(write());
    if (typeof record === 'number') return Promise.resolve(answer(record, { detail: 'Not found' }));
    return Promise.resolve(answer(200, { ...PENDING, ...record }));
  });
}

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => window.history.replaceState(null, '', '/'));

function at(path: string) {
  window.history.replaceState(null, '', path);
}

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

const renderPage = () => render(<EnrollPage identity={IDENTITY} />, { wrapper: Wrapper });
const writes = () => fetchMock.mock.calls.filter(([, init]) => (init?.method ?? 'GET') !== 'GET');
const approveButton = () => screen.getByRole('button', { name: /^approve$|^approuver$/i });
const denyButton = () => screen.getByRole('button', { name: /^deny$|^refuser$/i });

describe('EnrollPage', () => {
  it('asks for the code when the address carries none, and looks it up however it was typed', async () => {
    at('/enroll');
    serve({});
    const user = userEvent.setup();
    renderPage();

    expect(fetchMock).not.toHaveBeenCalled();
    await user.type(screen.getByLabelText(/^code$/i), 'wdjb mjht');
    await user.click(screen.getByRole('button', { name: /find the request|trouver la demande/i }));

    expect(await screen.findByRole('heading', { name: /billing-worker/ })).toBeInTheDocument();
    expect(fetchMock.mock.calls[0][0]).toBe('/api/admin/enrollments/WDJBMJHT');
    // Written back, so a reload lands on the same request.
    expect(window.location.search).toBe('?code=WDJB-MJHT');
  });

  it('refuses a code that cannot be one before asking Janus', async () => {
    at('/enroll');
    const user = userEvent.setup();
    renderPage();

    await user.type(screen.getByLabelText(/^code$/i), 'AEIO-1234');
    await user.click(screen.getByRole('button', { name: /find the request|trouver la demande/i }));

    expect(screen.getByRole('alert')).toHaveTextContent(/eight consonants|huit consonnes/i);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('shows the code to compare and the evidence about the requester', async () => {
    at('/enroll?code=wdjb-mjht');
    serve({});
    renderPage();

    expect(await screen.findByText('WDJB-MJHT')).toBeInTheDocument();
    expect(screen.getByText(/printed in its own log|propre journal/i)).toBeInTheDocument();
    expect(screen.getByText('203.0.113.7')).toBeInTheDocument();
    expect(screen.getByText('billing-worker/1.4 reqwest/0.12')).toBeInTheDocument();
    expect(screen.getByText(PENDING.applicationId)).toBeInTheDocument();
    expect(screen.queryByRole('note')).not.toBeInTheDocument();
    expect(approveButton()).toBeEnabled();
  });

  it('says so when the request stated no address or software, rather than leaving a blank', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve({ requesterAddress: null, requesterAgent: null });
    renderPage();

    expect(await screen.findAllByText(/^not stated$|^non indiqué$/i)).toHaveLength(2);
  });

  it('approves, then says the service collects the key itself', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve({});
    const user = userEvent.setup();
    renderPage();

    await user.click(await screen.findByRole('button', { name: /^approve$|^approuver$/i }));

    expect(await screen.findByRole('heading', { name: /can collect its key|peut récupérer sa clé/i })).toBeInTheDocument();
    expect(writes().map(([path, init]) => [String(path), init.method])).toEqual([
      ['/api/admin/enrollments/WDJBMJHT/approve', 'POST'],
    ]);
  });

  it('denies, and says no key was issued', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve({});
    const user = userEvent.setup();
    renderPage();

    await user.click(await screen.findByRole('button', { name: /^deny$|^refuser$/i }));

    expect(await screen.findByRole('heading', { name: /gets no key|ne reçoit pas de clé/i })).toBeInTheDocument();
    expect(writes().map(([path]) => String(path))).toEqual(['/api/admin/enrollments/WDJBMJHT/deny']);
  });

  it('warns that a service that already had a key may be being taken over, and recommends denying', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve({ alreadyEnrolled: true });
    renderPage();

    expect(await screen.findByRole('note')).toHaveTextContent(/already has a key|a déjà une clé/i);
    expect(screen.getByRole('note')).toHaveTextContent(/take its place|prendre sa place/i);
    // Still possible — re-keying is legitimate — but no longer the button that looks recommended.
    expect(approveButton()).toBeEnabled();
    expect(denyButton()).toHaveClass('btn-primary');
    expect(approveButton()).toHaveClass('btn-secondary');
  });

  it('refuses to offer approval while other requests race for the same service', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve({ otherPending: 2 });
    renderPage();

    expect(await screen.findByRole('note')).toHaveTextContent(/2 other requests|2 autres demandes/i);
    expect(approveButton()).toBeDisabled();
    expect(denyButton()).toBeEnabled();
  });

  it('reports an approval refused because a second request arrived meanwhile', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve({}, () => answer(409, { detail: 'Several enrolments are pending for this application' }));
    const user = userEvent.setup();
    renderPage();

    await user.click(await screen.findByRole('button', { name: /^approve$|^approuver$/i }));

    expect(await screen.findByRole('alert')).toHaveTextContent('Several enrolments are pending');
  });

  it('says plainly when no request holds the code, and offers to enter another', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve(404);
    const user = userEvent.setup();
    renderPage();

    expect(await screen.findByRole('heading', { name: /no request with this code|aucune demande/i })).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: /enter another code|saisir un autre code/i }));

    expect(screen.getByLabelText(/^code$/i)).toBeInTheDocument();
    expect(window.location.search).toBe('');
  });

  it('says what became of a request that is no longer waiting', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve({ status: 'delivered' });
    renderPage();

    expect(await screen.findByRole('heading', { name: /already has its key|a déjà sa clé/i })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^approve$|^approuver$/i })).not.toBeInTheDocument();
  });

  it('says a request has expired, rather than that it does not exist, for the week the server keeps it', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve({ status: 'expired' });
    renderPage();

    expect(await screen.findByRole('heading', { name: /has expired|a expiré/i })).toBeInTheDocument();
    expect(screen.queryByRole('heading', { name: /no request with this code|aucune demande/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^approve$|^approuver$/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^deny$|^refuser$/i })).not.toBeInTheDocument();
  });

  it('redraws as the outcome when an approval is refused because the request lapsed meanwhile', async () => {
    at('/enroll?code=WDJB-MJHT');
    let lapsed = false;
    fetchMock.mockImplementation((_: string, init?: RequestInit) => {
      if ((init?.method ?? 'GET') !== 'GET') {
        lapsed = true;
        return Promise.resolve(answer(409, { detail: 'This enrolment is no longer pending' }));
      }
      return Promise.resolve(answer(200, { ...PENDING, status: lapsed ? 'expired' : 'pending' }));
    });
    const user = userEvent.setup();
    renderPage();

    await user.click(await screen.findByRole('button', { name: /^approve$|^approuver$/i }));

    expect(await screen.findByRole('heading', { name: /has expired|a expiré/i })).toBeInTheDocument();
  });

  it('redraws as the outcome when a denial is refused because another tab answered first', async () => {
    at('/enroll?code=WDJB-MJHT');
    let answered = false;
    fetchMock.mockImplementation((_: string, init?: RequestInit) => {
      if ((init?.method ?? 'GET') !== 'GET') {
        answered = true;
        return Promise.resolve(answer(409, { detail: 'This enrolment was already decided' }));
      }
      return Promise.resolve(answer(200, { ...PENDING, status: answered ? 'delivered' : 'pending' }));
    });
    const user = userEvent.setup();
    renderPage();

    await user.click(await screen.findByRole('button', { name: /^deny$|^refuser$/i }));

    expect(await screen.findByRole('heading', { name: /already has its key|a déjà sa clé/i })).toBeInTheDocument();
  });

  it('lets an approval be taken back until the service has collected its key', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve({});
    const user = userEvent.setup();
    renderPage();

    await user.click(await screen.findByRole('button', { name: /^approve$|^approuver$/i }));
    await user.click(await screen.findByRole('button', { name: /deny it after all|refuser finalement/i }));

    expect(await screen.findByRole('heading', { name: /gets no key|ne reçoit pas de clé/i })).toBeInTheDocument();
    expect(writes().map(([path]) => String(path))).toEqual([
      '/api/admin/enrollments/WDJBMJHT/approve',
      '/api/admin/enrollments/WDJBMJHT/deny',
    ]);
  });

  it('offers to take back an approval found on arrival, and says so when the key was collected first', async () => {
    at('/enroll?code=WDJB-MJHT');
    let collected = false;
    fetchMock.mockImplementation((_: string, init?: RequestInit) => {
      if ((init?.method ?? 'GET') !== 'GET') {
        collected = true;
        return Promise.resolve(answer(409, { detail: 'This enrolment was already decided' }));
      }
      return Promise.resolve(answer(200, { ...PENDING, status: collected ? 'delivered' : 'approved' }));
    });
    const user = userEvent.setup();
    renderPage();

    await user.click(await screen.findByRole('button', { name: /deny it after all|refuser finalement/i }));

    expect(await screen.findByRole('heading', { name: /already has its key|a déjà sa clé/i })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /deny it after all|refuser finalement/i })).not.toBeInTheDocument();
  });

  it('offers to try again when the request could not be read for another reason', async () => {
    at('/enroll?code=WDJB-MJHT');
    serve(500);
    const user = userEvent.setup();
    renderPage();

    expect(await screen.findByRole('alert')).toBeInTheDocument();
    serve({});
    await user.click(screen.getByRole('button', { name: /retry|réessayer/i }));
    await waitFor(() => expect(approveButton()).toBeEnabled());
  });
});
