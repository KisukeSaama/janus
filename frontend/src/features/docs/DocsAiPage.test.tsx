import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { redirectFor } from '../../app/routes';
import { ADMIN, answer, at, renderWithProviders, USER } from '../../test/render';

import { DocsAiPage } from './DocsAiPage';

/**
 * AI coding: the file for a repository and the assistant in the console, on one page. What is
 * protected: the file is the server's, asked for the service chosen and saved under its name; the
 * command carries the address the server states; the old addresses still land here.
 */

const fetchMock = vi.fn();
let services: { id: string; name: string }[];
let agentFile: (applicationId: string | null) => Response;

beforeEach(() => {
  services = [
    { id: 's2', name: 'ci-runner' },
    { id: 's1', name: 'billing-worker' },
  ];
  agentFile = (applicationId) => answer(200, { fileName: 'JANUS.md', content: `# Janus gateway for ${applicationId}\n${'x'.repeat(4_000)}`, apiCount: applicationId === 's1' ? 1 : 3 });
  fetchMock.mockReset();
  fetchMock.mockImplementation((path: string) => {
    const url = new URL(String(path), 'http://janus.test');
    if (url.pathname.endsWith('/mcp/server')) return Promise.resolve(answer(200, { url: 'https://janus.example.com/mcp' }));
    if (url.pathname.endsWith('/applications')) return Promise.resolve(answer(200, services));
    if (url.pathname.endsWith('/agent-file')) return Promise.resolve(agentFile(url.searchParams.get('applicationId')));
    return Promise.resolve(answer(200, []));
  });
  vi.stubGlobal('fetch', fetchMock);
  localStorage.setItem('janus.locale', 'en');
});

afterEach(() => at('/'));

const fileRequests = () => fetchMock.mock.calls.map(([path]) => String(path)).filter((path) => path.includes('/agent-file'));

function open(identity = ADMIN) {
  at('/docs/ai');
  return { user: userEvent.setup(), ...renderWithProviders(<DocsAiPage identity={identity} />) };
}

describe('DocsAiPage', () => {
  it('opens on its three sections, each reachable from the sub-navigation', () => {
    open();

    const nav = within(screen.getByRole('navigation', { name: 'Documentation' }));
    expect(nav.getByRole('link', { name: 'AI coding' })).toHaveAttribute('aria-current', 'page');
    expect(nav.getByRole('link', { name: 'Calling an API' })).toHaveAttribute('href', '/docs');
    expect(nav.getByRole('link', { name: 'JANUS.md' })).toHaveAttribute('href', '#file');
    expect(nav.getByRole('link', { name: 'Connect an assistant' })).toHaveAttribute('href', '#assistant');
    expect(document.getElementById('file')).not.toBeNull();
    expect(document.getElementById('assistant')).not.toBeNull();
  });

  it('keeps the old addresses, which now land here', () => {
    expect(redirectFor('/documentation/mcp')).toBe('/docs/ai');
    expect(redirectFor('/documentation/ai-coding')).toBe('/docs/ai');
  });

  it('asks the server for the file of the first service, never the sample one on the way', async () => {
    open();

    expect(await screen.findByText(/1 API ·/)).toBeInTheDocument();
    expect(fileRequests()).toEqual(['/api/admin/agent-file?applicationId=s1']);
    expect(screen.getByText(/about 1,000 tokens/)).toBeInTheDocument();
    expect(screen.getByRole('combobox', { name: 'Service' })).toHaveValue('s1');
  });

  it('writes the file again for the service chosen, with the plural its count asks for', async () => {
    const { user } = open();
    await screen.findByText(/1 API ·/);

    await user.selectOptions(screen.getByRole('combobox', { name: 'Service' }), 's2');
    expect(await screen.findByText(/3 APIs ·/)).toBeInTheDocument();
    expect(fileRequests().at(-1)).toBe('/api/admin/agent-file?applicationId=s2');
  });

  it('saves the server’s file under its own name', async () => {
    const blobs: Blob[] = [];
    vi.stubGlobal('URL', Object.assign(URL, { createObjectURL: vi.fn((blob: Blob) => (blobs.push(blob), 'blob:x')), revokeObjectURL: vi.fn() }));
    let saved = '';
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      saved = this.download;
    });
    const { user } = open();

    const download = screen.getByRole('button', { name: 'Download JANUS.md' });
    expect(download).toBeDisabled();
    await waitFor(() => expect(download).toBeEnabled());
    await user.click(download);

    expect(saved).toBe('JANUS.md');
    expect(await blobs[0].text()).toContain('# Janus gateway for s1');
    expect(await screen.findByText('JANUS.md downloaded.')).toBeInTheDocument();
  });

  it('offers the sample file, and says so, when no service exists', async () => {
    services = [];
    agentFile = () => answer(200, { fileName: 'JANUS.md', content: '# Janus gateway\n', apiCount: 0 });
    open();

    expect(await screen.findByText(/the file carries sample values/i)).toBeInTheDocument();
    expect(await screen.findByText(/the file says how to ask for one/i)).toBeInTheDocument();
    expect(fileRequests()).toEqual(['/api/admin/agent-file']);
    expect(screen.queryByRole('combobox', { name: 'Service' })).not.toBeInTheDocument();
  });

  it('says plainly that the file could not be written, and retries', async () => {
    agentFile = () => answer(500, {});
    const { user } = open();

    expect(await screen.findByRole('alert')).toHaveTextContent(/something went wrong/i);
    agentFile = () => answer(200, { fileName: 'JANUS.md', content: '# Janus\n', apiCount: 2 });
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText(/2 APIs ·/)).toBeInTheDocument();
  });

  it('prints the server address into the command that adds it', async () => {
    open();

    expect(await screen.findByText('claude mcp add --transport http janus https://janus.example.com/mcp')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Copy the address' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Copy the command' })).toBeInTheDocument();
  });

  it('says what an assistant may do with the catalogue according to the role, and where to disconnect it', async () => {
    const { unmount } = open();
    expect(screen.getByText('Add, change and delete APIs.')).toBeInTheDocument();
    unmount();

    open(USER);
    expect(screen.getByText(/adding or changing one is for administrators/i)).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /see and disconnect your assistants/i })).toHaveAttribute('href', '/settings/assistants');
  });
});
