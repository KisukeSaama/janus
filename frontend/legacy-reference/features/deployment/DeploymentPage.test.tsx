import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { I18nProvider } from '../../i18n';
import { DeploymentPage } from './DeploymentPage';

const fetchMock = vi.fn();

function answer(status: number, body: unknown = {}) {
  return { ok: status >= 200 && status < 300, status, headers: { get: () => null }, json: async () => body } as unknown as Response;
}

beforeEach(() => {
  // The loading skeleton asks whether it is on a narrow screen; jsdom answers nothing without this.
  vi.stubGlobal(
    'matchMedia',
    vi.fn(() => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() })),
  );
  fetchMock.mockReset();
  fetchMock.mockImplementation((_path: string, init?: RequestInit) =>
    Promise.resolve(
      answer(200, init?.method === 'PUT' ? JSON.parse(String(init.body)) : { keyRotationDays: 90, updatedAt: '2026-11-01T00:00:00Z' }),
    ),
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

describe('DeploymentPage', () => {
  it('turns the key rotation reminder off', async () => {
    const user = userEvent.setup();
    render(<DeploymentPage />, { wrapper: Wrapper });

    const select = await screen.findByRole('combobox', { name: /rotation/i });
    expect(select).toHaveValue('90');
    const save = screen.getByRole('button', { name: /save|enregistrer/i });
    expect(save).toBeDisabled();

    await user.selectOptions(select, '0');
    await user.click(save);

    await waitFor(() => expect(fetchMock.mock.calls.some(([, init]) => init?.method === 'PUT')).toBe(true));
    const [path, init] = fetchMock.mock.calls.find(([, i]) => i?.method === 'PUT')!;
    expect(String(path)).toContain('/api/admin/settings');
    expect(JSON.parse(String(init.body))).toEqual({ keyRotationDays: 0 });
  });
});
