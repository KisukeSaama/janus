import { afterEach, describe, expect, it, vi } from 'vitest';

import { AGENT_FILE_NAME, downloadFile, estimateTokens } from './agentFile';

afterEach(() => vi.unstubAllGlobals());

describe('the agent file', () => {
  it('keeps the name the agent looks for it by', () => {
    expect(AGENT_FILE_NAME).toBe('JANUS.md');
  });

  it('estimates its cost to the nearest fifty tokens', () => {
    expect(estimateTokens('')).toBe(0);
    expect(estimateTokens('x'.repeat(4_000))).toBe(1_000);
    expect(estimateTokens('x'.repeat(4_090))).toBe(1_000);
    expect(estimateTokens('x'.repeat(4_110))).toBe(1_050);
  });

  it('is saved as markdown under its own name', async () => {
    const blobs: Blob[] = [];
    vi.stubGlobal(
      'URL',
      Object.assign(URL, {
        createObjectURL: vi.fn((blob: Blob) => {
          blobs.push(blob);
          return 'blob:janus';
        }),
        revokeObjectURL: vi.fn(),
      }),
    );
    let saved = '';
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      saved = this.download;
    });

    downloadFile('JANUS.md', '# Janus gateway\n');

    expect(saved).toBe('JANUS.md');
    expect(blobs[0].type).toBe('text/markdown;charset=utf-8');
    expect(await blobs[0].text()).toBe('# Janus gateway\n');
    expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:janus');
    expect(document.querySelector('a[download]')).toBeNull();
  });
});
