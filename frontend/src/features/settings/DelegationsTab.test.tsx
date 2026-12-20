import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { answer, at, renderWithProviders, USER } from '../../test/render';
import { SettingsPage } from './SettingsPage';

const GRACE = { id: 'd1', username: 'grace', displayName: 'Grace Hopper', level: 'VIEWER', createdAt: '2026-12-01T00:00:00Z', updatedAt: '2026-12-01T00:00:00Z' };
const LINUS = { id: 'o1', username: 'linus', displayName: 'Linus T', level: 'MANAGER' };

const fetchMock = vi.fn();
let granted: unknown[];

beforeEach(() => {
  granted = [GRACE];
  fetchMock.mockReset();
  fetchMock.mockImplementation((input: string, init?: RequestInit) => {
    const path = String(input).split('?')[0];
    const method = init?.method ?? 'GET';
    if (path.endsWith('/delegations') && method === 'GET') return Promise.resolve(answer(200, { granted, received: [LINUS] }));
    if (path.endsWith('/delegations') && method === 'POST') {
      const asked = JSON.parse(String(init?.body));
      if (asked.username === 'nobody') return Promise.resolve(answer(404, { detail: 'No account can sign in under this username' }));
      const made = { ...GRACE, id: 'd2', username: asked.username, displayName: 'Alan Turing', level: asked.level };
      granted = [...granted, made];
      return Promise.resolve(answer(200, made));
    }
    if (path.endsWith('/delegations/d1') && method === 'PUT') return Promise.resolve(answer(200, { ...GRACE, level: 'EDITOR' }));
    if (path.endsWith('/session/acting-as')) return Promise.resolve(answer(200, { ...USER, actingFor: LINUS }));
    if (method === 'DELETE') {
      granted = [];
      return Promise.resolve(answer(204));
    }
    return Promise.resolve(answer(200, []));
  });
  vi.stubGlobal('fetch', fetchMock);
  localStorage.setItem('janus.locale', 'en');
});

afterEach(() => at('/'));

function open() {
  at('/settings/delegations');
  return { user: userEvent.setup(), ...renderWithProviders(<SettingsPage identity={USER} tab="delegations" />) };
}

const sent = (method: string, suffix: string) =>
  fetchMock.mock.calls.find(([path, init]) => String(path).endsWith(suffix) && (init?.method ?? 'GET') === method);
const row = async (name: string) => within((await screen.findByText(name)).closest('tr')!);

describe('Settings: delegated access', () => {
  it('lists both directions, each with its level', async () => {
    open();
    const grace = await row('Grace Hopper');
    expect(grace.getByRole('combobox', { name: 'Level for Grace Hopper' })).toHaveValue('VIEWER');
    const linus = await row('Linus T');
    expect(linus.getByText('Manager')).toBeInTheDocument();
  });

  it('lets somebody in by username at the level chosen, and says so when nobody has it', async () => {
    const { user } = open();
    await screen.findByText('Grace Hopper');
    await user.click(screen.getByRole('button', { name: 'Let someone in' }));
    const dialog = within(screen.getByRole('dialog'));
    expect(dialog.getByText(/Deletes nothing/)).toBeInTheDocument();

    await user.type(dialog.getByRole('textbox', { name: 'Their username' }), 'nobody');
    await user.click(dialog.getByRole('button', { name: 'Let them in' }));
    expect(await dialog.findByText('No account can sign in under this username')).toBeInTheDocument();

    await user.clear(dialog.getByRole('textbox', { name: 'Their username' }));
    await user.type(dialog.getByRole('textbox', { name: 'Their username' }), 'alan');
    await user.selectOptions(dialog.getByRole('combobox', { name: 'Level' }), 'MANAGER');
    await user.click(dialog.getByRole('button', { name: 'Let them in' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    const posted = fetchMock.mock.calls.filter(([path, init]) => String(path).endsWith('/delegations') && init?.method === 'POST');
    expect(JSON.parse(String(posted.at(-1)?.[1]?.body))).toEqual({ username: 'alan', level: 'MANAGER' });
    expect(await screen.findByText('Alan Turing')).toBeInTheDocument();
  });

  it('changes a level in place and revokes after a confirmation', async () => {
    const { user } = open();
    const grace = await row('Grace Hopper');
    await user.selectOptions(grace.getByRole('combobox', { name: 'Level for Grace Hopper' }), 'EDITOR');
    await waitFor(() => expect(JSON.parse(String(sent('PUT', '/delegations/d1')?.[1]?.body))).toEqual({ level: 'EDITOR' }));

    await user.click(grace.getByRole('button', { name: 'Revoke Grace Hopper' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Revoke' }));
    await waitFor(() => expect(sent('DELETE', '/delegations/d1')).toBeTruthy());
  });

  it('opens a workspace somebody lent, and leaves one', async () => {
    const { user } = open();
    const linus = await row('Linus T');
    await user.click(linus.getByRole('button', { name: 'Open' }));
    await waitFor(() => expect(JSON.parse(String(sent('PUT', '/session/acting-as')?.[1]?.body))).toEqual({ ownerId: 'o1' }));
    await waitFor(() => expect(window.location.pathname).toBe('/overview'));
  });

  it('leaves a workspace after a confirmation', async () => {
    const { user } = open();
    const linus = await row('Linus T');
    await user.click(linus.getByRole('button', { name: 'Leave Linus T’s workspace' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Leave' }));
    await waitFor(() => expect(sent('DELETE', '/delegations/received/o1')).toBeTruthy());
  });
});
