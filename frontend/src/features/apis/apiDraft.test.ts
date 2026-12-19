import { describe, expect, it } from 'vitest';

import type { Provider } from '../../api';
import { NEW_API, draftFrom, problemOf, signInNeedsClient, toApiInput } from './apiDraft';

/**
 * The API endpoint replaces the whole record, so a form that forgets a field clears it. Opening an API
 * and saving it untouched must send back everything it had.
 */

const base: Provider = {
  id: 'p1',
  name: 'Exchange',
  slug: 'exchange',
  baseUrl: 'https://api.exchange.example',
  enabled: true,
  allowPrivateDestination: false,
  cacheEnabled: false,
  cacheTtlSeconds: 30,
  normalizeJson: true,
  jsonArrayPaths: 'items',
  graphqlPath: '/graphql',
  graphqlMaxDepth: 8,
  graphqlMaxAliases: 20,
  rateLimitPerMinute: 600,
  rateLimitBurst: 50,
  authType: 'HMAC_SIGNATURE',
  headerName: 'CB-ACCESS-KEY',
  signatureAlgorithm: 'HMAC_SHA512',
  signatureTemplate: '{timestamp}{method}{path}{body}',
  signatureEncoding: 'BASE64',
  signatureHeader: 'CB-ACCESS-SIGN',
  timestampHeader: 'CB-ACCESS-TIMESTAMP',
  connectionAuthorizationUrl: 'https://login.exchange.example/authorize',
  connectionTokenUrl: 'https://login.exchange.example/token',
  connectionScopes: 'wallet:read',
  connectionClientAuth: 'POST',
  activated: false,
  createdAt: '2026-01-01T00:00:00Z',
};

describe('API draft', () => {
  it('sends back the signing recipe, the sign-in settings and the advanced options untouched', () => {
    const input = toApiInput(draftFrom(base));

    expect(input).toMatchObject({
      authType: 'HMAC_SIGNATURE',
      headerName: 'CB-ACCESS-KEY',
      signatureAlgorithm: 'HMAC_SHA512',
      signatureTemplate: '{timestamp}{method}{path}{body}',
      signatureEncoding: 'BASE64',
      signatureHeader: 'CB-ACCESS-SIGN',
      signatureParameter: null,
      timestampHeader: 'CB-ACCESS-TIMESTAMP',
      connectionAuthorizationUrl: 'https://login.exchange.example/authorize',
      connectionTokenUrl: 'https://login.exchange.example/token',
      connectionScopes: 'wallet:read',
      connectionClientAuth: 'POST',
      cacheEnabled: false,
      cacheTtlSeconds: 30,
      normalizeJson: true,
      jsonArrayPaths: 'items',
      graphqlPath: '/graphql',
      graphqlMaxDepth: 8,
      graphqlMaxAliases: 20,
      rateLimitPerMinute: 600,
      rateLimitBurst: 50,
    });
    expect(problemOf(draftFrom(base))).toBeNull();
  });

  it('clears what belongs to another way of authenticating, and a withdrawn sign-in as a block', () => {
    const draft = { ...draftFrom(base), authType: 'BEARER' as const, connectable: false };
    const input = toApiInput(draft);

    expect(input.signatureTemplate).toBeNull();
    expect(input.headerName).toBeNull();
    expect(input.connectionAuthorizationUrl).toBeNull();
    expect(input.connectionClientAuth).toBeNull();
  });

  it('refuses a signature placed both in a header and a parameter, or in neither', () => {
    const draft = draftFrom(base);
    expect(problemOf({ ...draft, signing: { ...draft.signing, signatureParameter: 'sig' } })).toBe('apis.problem.signPlace');
    expect(problemOf({ ...draft, signing: { ...draft.signing, signatureHeader: '' } })).toBe('apis.problem.signPlace');
  });

  it('names the first thing missing, in the order the form asks for it', () => {
    expect(problemOf(NEW_API)).toBe('apis.problem.name');
    const named = { ...NEW_API, name: 'Stripe' };
    expect(problemOf(named)).toBe('apis.problem.baseUrl');
    const placed = { ...named, baseUrl: 'https://api.stripe.com' };
    expect(problemOf(placed)).toBe('apis.problem.slug');
    const ready = { ...placed, slug: 'stripe' };
    expect(problemOf(ready)).toBeNull();
    expect(problemOf({ ...ready, authType: 'API_KEY_HEADER', headerName: ' ' })).toBe('apis.problem.headerName');
    expect(problemOf({ ...ready, authType: 'API_KEY_QUERY', queryParameter: '' })).toBe('apis.problem.queryParameter');
    expect(problemOf({ ...ready, authType: 'OAUTH2_CLIENT_CREDENTIALS' })).toBe('apis.problem.tokenUrl');
    expect(problemOf({ ...ready, authType: 'HMAC_SIGNATURE' })).toBe('apis.problem.signTemplate');
    expect(problemOf({ ...ready, connectable: true, connectionAuthorizationUrl: 'https://a.example/authorize' })).toBe('apis.problem.signIn');
    expect(problemOf({ ...ready, graphql: true, graphqlPath: '' })).toBe('apis.problem.graphqlPath');
  });

  it('starts a new API on the backend defaults', () => {
    expect(toApiInput(NEW_API)).toMatchObject({ enabled: true, cacheEnabled: true, graphqlPath: null, authType: 'BEARER' });
  });

  it('asks for an OAuth client of its own only where sign-in cannot reuse the stored one', () => {
    expect(signInNeedsClient(base)).toBe(true);
    expect(signInNeedsClient({ ...base, authType: 'OAUTH2_CLIENT_CREDENTIALS' })).toBe(false);
    expect(signInNeedsClient({ ...base, authType: 'NONE' })).toBe(false);
    expect(signInNeedsClient({ ...base, connectionAuthorizationUrl: undefined })).toBe(false);
  });
});
