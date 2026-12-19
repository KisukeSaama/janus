import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ADMIN, answer, at, renderWithProviders } from '../../test/render';

import { DocsAiPage } from './DocsAiPage';
import { DocsPage } from './DocsPage';

/**
 * The guide is a quick reference. What is protected: the way to each section and to the other
 * page, examples built from an access that exists, and the vocabulary (the reader's five words,
 * never the schema's) in both languages.
 */

const fetchMock = vi.fn();
let accesses: unknown[];

beforeEach(() => {
  accesses = [
    { id: 'g1', applicationId: 'svc-billing', applicationName: 'billing-worker', providerId: 'p1', providerName: 'Stripe' },
    { id: 'g2', applicationId: 'svc-ci', applicationName: 'ci-runner', providerId: 'p2', providerName: 'GitHub' },
  ];
  fetchMock.mockReset();
  fetchMock.mockImplementation((path: string) => {
    const url = String(path);
    if (url.endsWith('/grants')) return Promise.resolve(answer(200, accesses));
    if (url.includes('/providers')) {
      return Promise.resolve(
        answer(200, {
          content: [
            { id: 'p1', name: 'Stripe', slug: 'stripe' },
            { id: 'p2', name: 'GitHub', slug: 'github' },
          ],
          totalPages: 1,
        }),
      );
    }
    if (url.endsWith('/mcp/server')) return Promise.resolve(answer(200, { url: 'https://janus.example.com/mcp' }));
    if (url.includes('/agent-file')) return Promise.resolve(answer(200, { fileName: 'JANUS.md', content: '# Janus\n', apiCount: 2 }));
    return Promise.resolve(answer(200, []));
  });
  vi.stubGlobal('fetch', fetchMock);
  localStorage.setItem('janus.locale', 'en');
});

afterEach(() => at('/'));

describe('DocsPage', () => {
  it('leads to each section and to the AI page from the sub-navigation', () => {
    at('/docs');
    renderWithProviders(<DocsPage identity={ADMIN} />);

    const nav = within(screen.getByRole('navigation', { name: 'Documentation' }));
    expect(nav.getByRole('link', { name: 'Calling an API' })).toHaveAttribute('aria-current', 'page');
    expect(nav.getByRole('link', { name: 'AI coding' })).toHaveAttribute('href', '/docs/ai');
    const sections = ['How a call is made', 'Headers', 'Getting a key at boot', 'Short-lived tokens', 'Errors', 'Limits'];
    for (const title of sections) {
      const href = nav.getByRole('link', { name: title }).getAttribute('href')!;
      expect(document.querySelector(href)).not.toBeNull();
      expect(screen.getByRole('heading', { level: 2, name: title })).toBeInTheDocument();
    }
  });

  it('builds the examples from an access that exists, and lets the reader pick another', async () => {
    at('/docs');
    const user = userEvent.setup();
    renderWithProviders(<DocsPage identity={ADMIN} />);

    const origin = window.location.origin;
    expect((await screen.findAllByText(new RegExp(`curl ${origin}/gateway/stripe/v1/orders`), { selector: 'code' })).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/X-Janus-Application-Id: svc-billing/).length).toBeGreaterThan(0);
    // The service asking for its key uses the same id.
    expect(screen.getByText(/client_id=svc-billing\s*$/, { selector: 'code' })).toBeInTheDocument();

    await user.selectOptions(screen.getByRole('combobox', { name: 'Examples for' }), 'g2');
    expect(screen.getAllByText(new RegExp(`${origin}/gateway/github/v1/orders`)).length).toBeGreaterThan(0);
  });

  it('uses sample values, and says so, when no access exists', async () => {
    accesses = [];
    at('/docs');
    renderWithProviders(<DocsPage identity={ADMIN} />);

    expect(await screen.findByText(/examples use sample values/i)).toBeInTheDocument();
    expect(screen.getAllByText(/janus\.example\.com\/gateway\/payments/).length).toBeGreaterThan(0);
    expect(screen.queryByRole('combobox', { name: 'Examples for' })).not.toBeInTheDocument();
  });

  it('shows the same call in another language', async () => {
    at('/docs');
    const user = userEvent.setup();
    renderWithProviders(<DocsPage identity={ADMIN} />);

    await user.click(screen.getByRole('radio', { name: 'Python' }));
    expect(screen.getByText('janus.py')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Copy the example: janus.py' })).toBeInTheDocument();
  });

  it('never prints a key', () => {
    at('/docs');
    const { container } = renderWithProviders(<DocsPage identity={ADMIN} />);
    expect(container.innerHTML).not.toMatch(/jns_|jnt_/);
  });

  it.each(['en', 'fr'])('speaks the reader’s vocabulary on both pages (%s)', async (locale) => {
    localStorage.setItem('janus.locale', locale);
    at('/docs');
    const guide = renderWithProviders(<DocsPage identity={ADMIN} />);
    const ai = renderWithProviders(<DocsAiPage identity={ADMIN} />);
    await screen.findByText('claude mcp add --transport http janus https://janus.example.com/mcp');

    for (const { container } of [guide, ai]) {
      const copy = container.cloneNode(true) as HTMLElement;
      // Code is the protocol's wording, not ours: `grant_type`, `AppServiceProvider`.
      copy.querySelectorAll('pre, code, dt').forEach((node) => node.remove());
      expect(copy.textContent).not.toMatch(/\b(activations?|connections?|connexions?|grants?|credentials?|providers?|registry|registre)\b/i);
    }
  });
});
