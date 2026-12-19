import { describe, expect, it } from 'vitest';

import { parsePath, parseStandalone, providePath } from './routes';

/** The pages answered above the console are recognised by their address alone, and nothing else is. */
describe('parseStandalone', () => {
  it('recognises the consent screen', () => {
    expect(parseStandalone('/mcp/authorize')).toEqual({ screen: 'consent' });
  });

  it('recognises an assistant’s link for a secret, and reads the credential back out of it', () => {
    expect(parseStandalone(providePath('c 1'))).toEqual({ screen: 'provide', credentialId: 'c 1' });
    expect(parseStandalone('/credentials/c1/provide')).toEqual({ screen: 'provide', credentialId: 'c1' });
  });

  it('recognises the enrollment page, with or without a trailing slash', () => {
    expect(parseStandalone('/enroll')).toEqual({ screen: 'enroll' });
    expect(parseStandalone('/enroll/')).toEqual({ screen: 'enroll' });
    expect(parseStandalone('/enrollments')).toBeNull();
  });

  it('leaves a malformed escape as typed rather than failing to draw anything', () => {
    expect(parseStandalone('/credentials/%E0%A4%A/provide')).toEqual({
      screen: 'provide',
      credentialId: '%E0%A4%A',
    });
  });

  it('leaves the console’s own destinations to the console', () => {
    expect(parseStandalone('/registry/credentials')).toBeNull();
    expect(parseStandalone('/credentials/c1')).toBeNull();
    expect(parseStandalone('/credentials/c1/provide/more')).toBeNull();
    expect(parsePath('/registry/credentials')).toEqual({ page: 'credentials' });
  });
});
