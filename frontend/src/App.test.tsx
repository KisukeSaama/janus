import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import App from './App';
import { I18nProvider } from './i18n';
import { ThemeProvider } from './theme';

/**
 * An MCP client's request can arrive at a browser that is not signed in. Signing in does not move the
 * address, so the request it came for is the screen that appears next, rather than the console.
 */

const fetchMock = vi.fn();

beforeEach(() => {
  fetchMock.mockReset();
  fetchMock.mockImplementation((path: string, init?: RequestInit) => {
    const url = String(path);
    const method = init?.method ?? 'GET';
    if (url.endsWith('/session')) {
      return Promise.resolve(
        method === 'POST'
          ? answer(200, { id: 'u1', username: 'ada', displayName: 'Ada Lovelace', role: 'USER' })
          : answer(401),
      );
    }
    if (url.endsWith('/credentials/c1')) {
      return Promise.resolve(
        answer(200, {
          id: 'c1',
          name: 'stripe',
          providerId: 'p1',
          providerName: 'Stripe',
          authType: 'BEARER',
          enabled: true,
          awaitingAuthorization: false,
          status: 'awaiting_secret',
          requestedAt: '2026-12-18T09:00:00Z',
          requestExpiresAt: '2026-12-25T09:00:00Z',
          createdAt: '2026-12-18T09:00:00Z',
        }),
      );
    }
    if (url.endsWith('/enrollments/WDJBMJHT')) {
      return Promise.resolve(
        answer(200, {
          id: 'e1',
          applicationId: 'a1',
          applicationName: 'billing-worker',
          status: 'pending',
          requestedAt: '2026-12-18T09:00:00Z',
          expiresAt: '2026-12-18T09:15:00Z',
          requesterAddress: '203.0.113.7',
          requesterAgent: 'billing-worker/1.4',
          otherPending: 0,
          alreadyEnrolled: false,
        }),
      );
    }
    if (url.includes('/mcp/authorizations/')) {
      return Promise.resolve(
        answer(200, {
          clientName: 'Claude Code',
          redirectUri: 'http://127.0.0.1:33418/callback',
          redirectHost: '127.0.0.1:33418',
          loopback: true,
          expiresAt: '2026-09-22T10:15:00Z',
        }),
      );
    }
    return Promise.resolve(answer(200, []));
  });
  vi.stubGlobal('fetch', fetchMock);
  window.history.replaceState(null, '', '/mcp/authorize?request=r1');
});

afterEach(() => window.history.replaceState(null, '', '/'));

function answer(status: number, body: unknown = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: () => null },
    json: async () => body,
  } as unknown as Response;
}

function Wrapper({ children }: { children: ReactNode }) {
  return (
    <ThemeProvider>
      <I18nProvider>{children}</I18nProvider>
    </ThemeProvider>
  );
}

describe('App', () => {
  it('asks for a sign-in first, then shows the request it arrived with instead of the console', async () => {
    const user = userEvent.setup();
    render(<App />, { wrapper: Wrapper });

    await user.type(await screen.findByLabelText(/username|identifiant/i), 'ada');
    await user.type(screen.getByLabelText(/password|mot de passe/i), 'hunter2');
    await user.click(screen.getByRole('button', { name: /sign in|se connecter/i }));

    expect(await screen.findByText('“Claude Code”')).toBeInTheDocument();
    expect(screen.getByText('127.0.0.1:33418')).toBeInTheDocument();
    // Standalone: no rail offering the rest of the console in the middle of the decision.
    expect(screen.queryByRole('navigation')).not.toBeInTheDocument();
  });

  it('keeps an assistant’s link for a secret through the sign-in, and opens it standalone', async () => {
    window.history.replaceState(null, '', '/credentials/c1/provide');
    const user = userEvent.setup();
    render(<App />, { wrapper: Wrapper });

    await user.type(await screen.findByLabelText(/username|identifiant/i), 'ada');
    await user.type(screen.getByLabelText(/password|mot de passe/i), 'hunter2');
    await user.click(screen.getByRole('button', { name: /sign in|se connecter/i }));

    expect(await screen.findByRole('heading', { name: /secret for stripe|secret de stripe/i })).toBeInTheDocument();
    expect(window.location.pathname).toBe('/credentials/c1/provide');
    expect(screen.queryByRole('navigation')).not.toBeInTheDocument();
  });

  it('keeps a service’s enrollment code through the sign-in, query string included', async () => {
    window.history.replaceState(null, '', '/enroll?code=WDJB-MJHT');
    const user = userEvent.setup();
    render(<App />, { wrapper: Wrapper });

    await user.type(await screen.findByLabelText(/username|identifiant/i), 'ada');
    await user.type(screen.getByLabelText(/password|mot de passe/i), 'hunter2');
    await user.click(screen.getByRole('button', { name: /sign in|se connecter/i }));

    expect(await screen.findByText('WDJB-MJHT')).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: /billing-worker/ })).toBeInTheDocument();
  });
});
