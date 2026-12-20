import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { page } from '../test/fixtures';
import { ADMIN, answer, at, renderWithProviders, USER } from '../test/render';
import { Console } from './Console';

const fetchMock = vi.fn();

beforeEach(() => {
  fetchMock.mockReset();
  // The shape each address answers in: the catalogue and the journal are pages, the feed is an
  // object, everything else a list.
  fetchMock.mockImplementation((input: string) => {
    const path = String(input).split('?')[0];
    if (path.endsWith('/grants')) return Promise.resolve(answer(200, [{ id: 'g1', applicationId: 's 1', providerId: 'p1' }]));
    if (path.endsWith('/providers') || path.endsWith('/audit-events')) return Promise.resolve(answer(200, page([])));
    if (path.endsWith('/audit-events/summary')) return Promise.resolve(answer(200, { calls: 0, failed: 0 }));
    if (path.endsWith('/notifications')) return Promise.resolve(answer(200, { items: [], unread: 0 }));
    if (path.endsWith('/settings')) return Promise.resolve(answer(200, { keyRotationDays: 90, updatedAt: '2026-12-01T00:00:00Z' }));
    return Promise.resolve(answer(200, []));
  });
  vi.stubGlobal('fetch', fetchMock);
  localStorage.clear();
});

afterEach(() => at('/'));

const main = () => within(screen.getByRole('navigation', { name: 'Main' }));

describe('Console', () => {
  it('offers the four places, then Settings and Documentation, and nothing else', () => {
    at('/overview');
    renderWithProviders(<Console identity={ADMIN} />);

    expect(main().getAllByRole('link').map((link) => [link.textContent, link.getAttribute('href')])).toEqual([
      ['Overview', '/overview'],
      ['Services', '/services'],
      ['APIs', '/apis'],
      ['Activity', '/activity'],
    ]);
    expect(screen.getByRole('link', { name: 'Settings' })).toHaveAttribute('href', '/settings/accounts');
    expect(screen.getByRole('link', { name: 'Documentation' })).toHaveAttribute('href', '/docs');
    expect(screen.getByText('Ada Lovelace')).toBeInTheDocument();
    expect(screen.getByText('Administrator')).toBeInTheDocument();
  });

  it('marks where the reader is, a record’s page counting as its list', async () => {
    at('/overview');
    const user = userEvent.setup();
    renderWithProviders(<Console identity={ADMIN} />);
    expect(main().getByRole('link', { name: 'Overview' })).toHaveAttribute('aria-current', 'page');
    expect(screen.getByRole('heading', { level: 1, name: 'Overview' })).toBeInTheDocument();

    await user.click(main().getByRole('link', { name: 'APIs' }));
    expect(window.location.pathname).toBe('/apis');
    expect(main().getByRole('link', { name: 'APIs' })).toHaveAttribute('aria-current', 'page');
    expect(main().getByRole('link', { name: 'Overview' })).not.toHaveAttribute('aria-current');
  });

  it('keeps Services marked on one service’s page, with the way back to the list', () => {
    at('/services/s1');
    renderWithProviders(<Console identity={ADMIN} />);
    expect(main().getByRole('link', { name: 'Services' })).toHaveAttribute('aria-current', 'page');
    expect(within(screen.getByRole('main')).getByRole('link', { name: 'Services' })).toHaveAttribute('href', '/services');
  });

  it.each([
    ['/', '/overview'],
    ['/dashboard', '/overview'],
    ['/registry/applications', '/services'],
    ['/registry/credentials', '/apis'],
    ['/accounts', '/settings/accounts'],
    ['/deployment', '/settings/deployment'],
    ['/documentation/ai-coding', '/docs/ai'],
    ['/no-such-page', '/overview'],
  ])('replaces the old address %s with %s', async (from, to) => {
    at(from);
    renderWithProviders(<Console identity={ADMIN} />);
    await waitFor(() => expect(window.location.pathname).toBe(to));
    expect(await screen.findByRole('heading', { level: 1 })).toBeInTheDocument();
  });

  it('sends the old address of one access to the service it belongs to', async () => {
    at('/connections/g1');
    renderWithProviders(<Console identity={ADMIN} />);
    await waitFor(() => expect(window.location.pathname).toBe('/services/s%201'));
  });

  it('sends the old address of an access that is gone to the list of services', async () => {
    at('/connections/nope');
    renderWithProviders(<Console identity={ADMIN} />);
    await waitFor(() => expect(window.location.pathname).toBe('/services'));
  });

  it('puts the notifications bell in the page header', () => {
    at('/services');
    renderWithProviders(<Console identity={ADMIN} />);
    expect(within(screen.getByRole('main')).getByRole('button', { name: 'Notifications' })).toBeInTheDocument();
  });

  it('shows an administrator every Settings tab, and anyone else only their own', async () => {
    at('/settings/accounts');
    const { unmount } = renderWithProviders(<Console identity={ADMIN} />);
    expect(screen.getAllByRole('tab').map((tab) => tab.textContent)).toEqual(['Accounts', 'Delegated access', 'Assistants', 'Deployment']);
    unmount();

    at('/settings/accounts');
    renderWithProviders(<Console identity={USER} />);
    expect(screen.getAllByRole('tab').map((tab) => tab.textContent)).toEqual(['Delegated access', 'Assistants']);
    await waitFor(() => expect(window.location.pathname).toBe('/settings/delegations'));
    expect(screen.getByRole('link', { name: 'Settings' })).toHaveAttribute('href', '/settings/delegations');
  });

  it('says whose workspace it shows while acting for somebody, and keeps the person’s own role', async () => {
    at('/apis');
    const user = userEvent.setup();
    const acting = { ...ADMIN, actingFor: { id: 'owner-1', username: 'grace', displayName: 'Grace Hopper', level: 'EDITOR' as const } };
    fetchMock.mockImplementation((input: string, init?: RequestInit) => {
      const path = String(input).split('?')[0];
      if (path.endsWith('/session/acting-as') && init?.method === 'DELETE') return Promise.resolve(answer(200, ADMIN));
      if (path.endsWith('/session/delegations')) return Promise.resolve(answer(200, [acting.actingFor]));
      if (path.endsWith('/providers') || path.endsWith('/audit-events')) return Promise.resolve(answer(200, page([])));
      if (path.endsWith('/notifications')) return Promise.resolve(answer(200, { items: [], unread: 0 }));
      return Promise.resolve(answer(200, []));
    });
    renderWithProviders(<Console identity={acting} />);

    expect(screen.getByText(/You are acting for Grace Hopper \(Editor\)/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Workspace: Grace Hopper. Switch workspace' })).toBeInTheDocument();
    // An administrator still manages the catalogue, the accounts and the deployment from here; who
    // may enter a workspace and which assistants act for somebody stay each person's own.
    expect(screen.getByRole('link', { name: 'Settings' })).toHaveAttribute('href', '/settings/accounts');
    expect((await screen.findAllByRole('button', { name: 'Add an API' })).length).toBeGreaterThan(0);

    await user.click(screen.getByRole('button', { name: 'Back to my workspace' }));
    await waitFor(() =>
      expect(fetchMock.mock.calls.some(([path, init]) => String(path).endsWith('/session/acting-as') && init?.method === 'DELETE')).toBe(true),
    );
  });

  it('opens the navigation from the top bar’s menu button, and closes it on arrival', async () => {
    at('/overview');
    const user = userEvent.setup();
    renderWithProviders(<Console identity={ADMIN} />);

    const toggle = screen.getByRole('button', { name: 'Open menu' });
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    await user.click(toggle);
    expect(screen.getByRole('button', { name: 'Close menu' })).toHaveAttribute('aria-expanded', 'true');

    await user.click(main().getByRole('link', { name: 'Activity' }));
    expect(screen.getByRole('button', { name: 'Open menu' })).toHaveAttribute('aria-expanded', 'false');
  });

  it('keeps theme and language in the profile menu, and signs out from the sidebar', async () => {
    at('/overview');
    const user = userEvent.setup();
    renderWithProviders(<Console identity={ADMIN} />);

    await user.click(screen.getByRole('button', { name: /Ada Lovelace/ }));
    await user.click(screen.getByRole('radio', { name: 'Dark' }));
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(localStorage.getItem('janus.theme')).toBe('dark');

    await user.click(screen.getByRole('radio', { name: 'Français' }));
    expect(document.documentElement.lang).toBe('fr');
    expect(screen.getByRole('heading', { level: 1, name: 'Vue d’ensemble' })).toBeInTheDocument();

    await user.keyboard('{Escape}');
    await user.click(screen.getByRole('button', { name: 'Se déconnecter' }));
    await waitFor(() =>
      expect(fetchMock.mock.calls.some(([path, init]) => String(path).endsWith('/session') && init?.method === 'DELETE')).toBe(true),
    );
  });
});
