import { describe, expect, it } from 'vitest';

import { enrolSamples, gatewayUrl, PLACEHOLDER, samples, tokenSample, type SampleContext } from './samples';

const CTX: SampleContext = { origin: 'https://janus.example.com', slug: 'payments-api-v2', applicationId: 'svc-1', path: '/v1/orders' };

describe('the examples of the guide', () => {
  it('carry the gateway address and the service id of the access they are built from', () => {
    expect(gatewayUrl(CTX)).toBe('https://janus.example.com/gateway/payments-api-v2');
    for (const language of samples(CTX)) {
      const code = language.snippets.map((snippet) => snippet.code).join('\n');
      expect(code, language.id).toMatch(/payments-api-v2/);
    }
    expect(samples(CTX)[0].snippets[0].code).toContain('X-Janus-Application-Id: svc-1');
  });

  it('never print a key: every one reads it from the environment', () => {
    const everything = [...samples(CTX).flatMap((l) => l.snippets.map((s) => s.code)), tokenSample(CTX).code, enrolSamples(CTX).ask.code, enrolSamples(CTX).poll.code].join('\n');
    expect(everything).not.toMatch(/jns_|jnt_/);
    expect(everything).toContain('JANUS_API_KEY');
  });

  it('name a method after the gateway address of the API', () => {
    const php = samples(CTX).find((l) => l.id === 'php')!;
    expect(php.snippets.map((s) => s.code).join('\n')).toContain("Http::macro('paymentsApiV2'");
  });

  it('show a service asking for its key, then polling for it, with its id alone', () => {
    const { ask, poll } = enrolSamples(CTX);
    expect(ask.code).toContain('https://janus.example.com/oauth/device_authorization');
    expect(ask.code).toContain('client_id=svc-1');
    expect(poll.code).toContain('grant_type=urn:ietf:params:oauth:grant-type:device_code');
    expect(poll.code).toContain('device_code=$DEVICE_CODE');
  });

  it('fall back to sample values that cannot be mistaken for real ones', () => {
    expect(PLACEHOLDER.applicationId).toBe('00000000-0000-0000-0000-000000000000');
    expect(PLACEHOLDER.origin).toBe('https://janus.example.com');
  });
});
