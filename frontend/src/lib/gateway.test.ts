import { afterEach, describe, expect, it, vi } from 'vitest';

import { absolutePath, curlFor, gatewayUrl, probeGateway, toSlug } from './gateway';

afterEach(() => vi.unstubAllGlobals());

describe('gateway helpers', () => {
  it('uses the Janus origin and the API address, never the upstream one', () => {
    expect(gatewayUrl('tmdb', 'https://janus.example.net/')).toBe('https://janus.example.net/gateway/tmdb');
  });

  it('turns a name into an address the server accepts', () => {
    expect(toSlug('Payments API v2')).toBe('payments-api-v2');
    expect(toSlug('  Météo — France  ')).toBe('meteo-france');
    expect(toSlug(`${'a'.repeat(59)} b`)).toBe('a'.repeat(59));
  });

  it('reads a path typed without its slash as absolute', () => {
    expect(absolutePath(' v1/orders ')).toBe('/v1/orders');
    expect(absolutePath('')).toBe('');
  });

  it('writes a curl sample with the two Janus headers', () => {
    const sample = curlFor('tmdb', 'movie/11', 'svc-1', 'KEY');
    expect(sample).toContain('/gateway/tmdb/movie/11');
    expect(sample).toContain('X-Janus-Application-Id: svc-1');
    expect(sample).toContain('X-Janus-Api-Key: KEY');
  });
});

describe('probeGateway', () => {
  const answer = (status: number, type: string, body: unknown = {}) =>
    ({
      ok: status < 400,
      status,
      headers: { get: (name: string) => (name.toLowerCase() === 'content-type' ? type : null) },
      json: async () => body,
    }) as unknown as Response;

  it('says a call was forwarded whatever the API answered', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(answer(404, 'application/json')));
    expect(await probeGateway('tmdb', '/x', 's', 'k')).toMatchObject({ verdict: 'forwarded', status: 404 });
  });

  it('says Janus refused, with its reason, when the answer is a problem document', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(answer(403, 'application/problem+json', { detail: 'No access' })));
    expect(await probeGateway('tmdb', '/x', 's', 'k')).toMatchObject({ verdict: 'refused', detail: 'No access' });
  });

  it('says unreachable when nothing answered', async () => {
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('down')));
    expect(await probeGateway('tmdb', '/x', 's', 'k')).toMatchObject({ verdict: 'unreachable', status: 0 });
  });
});
