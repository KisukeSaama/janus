import { describe, expect, it } from 'vitest';

import { parseRoute, parseStandalone, paths, providePath, redirectFor } from './routes';

describe('parseRoute', () => {
  it('reads every address the console links to', () => {
    expect(parseRoute('/overview')).toEqual({ page: 'overview' });
    expect(parseRoute('/setup')).toEqual({ page: 'setup' });
    expect(parseRoute('/services')).toEqual({ page: 'services' });
    expect(parseRoute(paths.service('a b'))).toEqual({ page: 'service', id: 'a b' });
    expect(parseRoute('/apis')).toEqual({ page: 'apis' });
    expect(parseRoute(paths.api('p1'))).toEqual({ page: 'api', id: 'p1' });
    expect(parseRoute('/activity')).toEqual({ page: 'activity' });
    expect(parseRoute(paths.settings('assistants'))).toEqual({ page: 'settings', tab: 'assistants' });
    expect(parseRoute('/docs')).toEqual({ page: 'docs' });
    expect(parseRoute('/docs/ai')).toEqual({ page: 'docsAi' });
  });

  it('keeps an old address of one access to resolve it to its service', () => {
    expect(parseRoute('/connections/g1')).toEqual({ page: 'legacyAccess', id: 'g1' });
  });

  it('names no page for an address it does not know', () => {
    for (const path of ['/', '/dashboard', '/settings', '/settings/nope', '/docs/other', '/services/a/b', '/nowhere']) {
      expect(parseRoute(path)).toBeNull();
    }
  });

  it('writes the filter of Activity into its address', () => {
    expect(paths.activity()).toBe('/activity');
    expect(paths.activity({ service: 's 1' })).toBe('/activity?service=s+1');
  });
});

describe('redirectFor', () => {
  it.each([
    ['/', '/overview'],
    ['/dashboard', '/overview'],
    ['/connections', '/services'],
    ['/registry/applications', '/services'],
    ['/registry/credentials', '/apis'],
    ['/registry/providers', '/apis'],
    ['/registry/grants', '/services'],
    ['/accounts', '/settings/accounts'],
    ['/deployment', '/settings/deployment'],
    ['/settings', '/settings/accounts'],
    ['/documentation', '/docs'],
    ['/documentation/ai-coding', '/docs/ai'],
    ['/documentation/mcp', '/docs/ai'],
    ['/nowhere', '/overview'],
  ])('sends %s to %s', (from, to) => {
    expect(parseRoute(from)).toBeNull();
    expect(redirectFor(from)).toBe(to);
    // A redirect always lands on a page that exists.
    expect(parseRoute(to)).not.toBeNull();
  });
});

/** The pages answered above the console are recognised by their address alone, and nothing else is. */
describe('parseStandalone', () => {
  it('recognises the consent screen', () => {
    expect(parseStandalone('/mcp/authorize')).toEqual({ screen: 'consent' });
  });

  it('recognises an assistant’s link for a secret, and reads the record back out of it', () => {
    expect(parseStandalone(providePath('c 1'))).toEqual({ screen: 'provide', credentialId: 'c 1' });
    expect(parseStandalone('/credentials/c1/provide')).toEqual({ screen: 'provide', credentialId: 'c1' });
  });

  it('recognises the key approval page, with or without a trailing slash', () => {
    expect(parseStandalone('/enroll')).toEqual({ screen: 'enroll' });
    expect(parseStandalone('/enroll/')).toEqual({ screen: 'enroll' });
    expect(parseStandalone('/enrollments')).toBeNull();
  });

  it('leaves a malformed escape as typed rather than failing to draw anything', () => {
    expect(parseStandalone('/credentials/%E0%A4%A/provide')).toEqual({ screen: 'provide', credentialId: '%E0%A4%A' });
  });

  it('leaves the console’s own addresses to the console', () => {
    expect(parseStandalone('/apis')).toBeNull();
    expect(parseStandalone('/credentials/c1')).toBeNull();
    expect(parseStandalone('/credentials/c1/provide/more')).toBeNull();
  });
});
