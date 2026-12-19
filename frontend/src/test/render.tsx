import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, type RenderOptions } from '@testing-library/react';
import type { ReactElement, ReactNode } from 'react';

import type { Identity } from '../api';
import { ToastProvider } from '../components';
import { I18nProvider } from '../i18n';
import { ThemeProvider } from '../theme';

/** The console's own providers, minus the session gate: what any screen needs to render at all. */
export function Providers({ children }: { children: ReactNode }) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return (
    <QueryClientProvider client={client}>
      <ThemeProvider>
        <I18nProvider>
          <ToastProvider>{children}</ToastProvider>
        </I18nProvider>
      </ThemeProvider>
    </QueryClientProvider>
  );
}

/** `render`, inside the console's providers. English unless the test stores another locale first. */
export const renderWithProviders = (ui: ReactElement, options?: Omit<RenderOptions, 'wrapper'>) =>
  render(ui, { wrapper: Providers, ...options });

/** A fetch answer in the shape `src/api/client.ts` reads. */
export function answer(status: number, body: unknown = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: () => null },
    json: async () => body,
  } as unknown as Response;
}

export const ADMIN: Identity = { id: 'u1', username: 'ada', displayName: 'Ada Lovelace', role: 'ADMIN' };
export const USER: Identity = { id: 'u2', username: 'bob', displayName: 'Bob Martin', role: 'USER' };

/** Moves the address without a navigation, the way a test sets where the console starts. */
export const at = (path: string) => window.history.replaceState(null, '', path);
