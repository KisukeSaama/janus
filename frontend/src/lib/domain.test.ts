import { describe, expect, it } from 'vitest';

import type { Application, Credential, Grant, Provider } from '../api';
import { createTranslator } from '../i18n';

import {
  accessSummary,
  apiState,
  buildApis,
  credentialFor,
  credentialInputFor,
  hasLimits,
  isKeyOld,
  serviceState,
} from './domain';

const NOW = new Date('2026-12-19T12:00:00Z').getTime();
const DAY = 86_400_000;
const inDays = (days: number) => new Date(NOW + days * DAY).toISOString();

const provider = (over: Partial<Provider> = {}): Provider =>
  ({ id: 'p1', name: 'Stripe', slug: 'stripe', enabled: true, authType: 'BEARER', ...over }) as Provider;
const credential = (over: Partial<Credential> = {}): Credential =>
  ({
    id: 'c1',
    name: 'stripe-secret',
    providerId: 'p1',
    enabled: true,
    awaitingAuthorization: false,
    status: 'ready',
    createdAt: '2026-01-01T00:00:00Z',
    ...over,
  }) as Credential;
const service = (over: Partial<Application> = {}): Application =>
  ({ id: 's1', name: 'billing', enabled: true, apiKeyRotatedAt: inDays(-10), createdVia: 'console', ...over }) as Application;
const grant = (over: Partial<Grant> = {}): Grant =>
  ({
    id: 'g1',
    applicationId: 's1',
    providerId: 'p1',
    credentialId: 'c1',
    enabled: true,
    rateLimitPerMinute: 0,
    rateLimitBurst: 0,
    methods: [],
    allowAccountIdentity: true,
    ...over,
  }) as Grant;

describe('apiState', () => {
  it('is ready with a usable secret, and with none at all on an open API', () => {
    expect(apiState(provider(), credential(), NOW)).toBe('ready');
    expect(apiState(provider({ authType: 'NONE' }), undefined, NOW)).toBe('ready');
  });

  it('says the secret is missing when the account holds none', () => {
    expect(apiState(provider(), undefined, NOW)).toBe('secretMissing');
    expect(apiState(provider(), credential({ status: 'awaiting_secret' }), NOW)).toBe('secretMissing');
    // A request that lapsed leaves the secret missing, with nobody waiting for it.
    expect(apiState(provider(), credential({ status: 'expired', requestedAt: inDays(-9) }), NOW)).toBe('secretMissing');
  });

  it('says an assistant asked for it while the request stands', () => {
    expect(apiState(provider(), credential({ status: 'awaiting_secret', requestedAt: inDays(-1) }), NOW)).toBe('requested');
  });

  it('waits for a sign-in on an account connection, from an old server too', () => {
    expect(apiState(provider(), credential({ status: 'awaiting_connection' }), NOW)).toBe('waitingSignIn');
    expect(apiState(provider(), credential({ status: undefined, awaitingAuthorization: true }), NOW)).toBe('waitingSignIn');
  });

  it('reads the date recorded for the secret', () => {
    expect(apiState(provider(), credential({ expiresAt: inDays(-1) }), NOW)).toBe('expired');
    expect(apiState(provider(), credential({ expiresAt: inDays(5) }), NOW)).toBe('expiresSoon');
    expect(apiState(provider(), credential({ expiresAt: inDays(20) }), NOW)).toBe('expiresSoon');
    expect(apiState(provider(), credential({ expiresAt: inDays(200) }), NOW)).toBe('ready');
  });

  it('is paused when the API or its secret was switched off', () => {
    expect(apiState(provider({ enabled: false }), credential(), NOW)).toBe('paused');
    expect(apiState(provider(), credential({ enabled: false }), NOW)).toBe('paused');
  });
});

describe('credentialFor and buildApis', () => {
  it('prefers the secret that works over an older or disabled one', () => {
    const picked = credentialFor('p1', [
      credential({ id: 'old', enabled: false }),
      credential({ id: 'asked', status: 'awaiting_secret' }),
      credential({ id: 'good' }),
      credential({ id: 'other', providerId: 'p2' }),
    ]);
    expect(picked?.id).toBe('good');
    expect(credentialFor('p9', [credential()])).toBeUndefined();
  });

  it('lists every API by name with its state and how many services use it', () => {
    const apis = buildApis(
      [provider({ id: 'p2', name: 'Twilio' }), provider()],
      [credential()],
      [grant(), grant({ id: 'g2' }), grant({ id: 'g3', applicationId: 's2' })],
      NOW,
    );
    expect(apis.map((a) => [a.provider.name, a.state, a.usedBy])).toEqual([
      ['Stripe', 'ready', 2],
      ['Twilio', 'secretMissing', 0],
    ]);
  });

  it('repeats the API’s own way of presenting a secret, and stores none for an open API', () => {
    expect(credentialInputFor(provider({ headerName: 'X-Key' }), 'v')).toMatchObject({
      name: 'stripe-secret',
      providerId: 'p1',
      authType: 'BEARER',
      headerName: 'X-Key',
      secret: 'v',
      enabled: true,
    });
    expect(credentialInputFor(provider({ authType: 'NONE' }), 'ignored')).toMatchObject({ name: 'stripe-open', secret: null });
  });
});

describe('serviceState', () => {
  it('is paused when switched off, whatever else is true', () => {
    expect(serviceState(service({ enabled: false, lastCallAt: inDays(-1) }))).toBe('paused');
  });

  it('is never seen when it cannot have called, or when the page looked and found no call', () => {
    expect(serviceState(service({ createdVia: 'mcp', enrolledAt: null }))).toBe('neverSeen');
    expect(serviceState(service({ lastCallAt: null }))).toBe('neverSeen');
  });

  it('is active otherwise', () => {
    expect(serviceState(service())).toBe('active');
    expect(serviceState(service({ createdVia: 'mcp', enrolledAt: inDays(-2) }))).toBe('active');
    expect(serviceState(service({ lastCallAt: inDays(-1) }))).toBe('active');
    // Its last call outweighs how it was added.
    expect(serviceState(service({ createdVia: 'mcp', enrolledAt: null, lastCallAt: inDays(-1) }))).toBe('active');
  });

  it('flags a key older than the rotation age, and never when the age is zero', () => {
    expect(isKeyOld(service({ apiKeyRotatedAt: inDays(-100) }), 90, NOW)).toBe(true);
    expect(isKeyOld(service({ apiKeyRotatedAt: inDays(-100) }), 0, NOW)).toBe(false);
    expect(isKeyOld(service(), 90, NOW)).toBe(false);
  });
});

describe('accessSummary', () => {
  const en = createTranslator('en');
  const fr = createTranslator('fr');

  it('says "No limits" for an access that narrows nothing', () => {
    expect(hasLimits(grant())).toBe(false);
    expect(accessSummary(grant(), en.t, en.tc)).toBe('No limits');
    expect(accessSummary(grant(), fr.t, fr.tc)).toBe('Aucune limite');
  });

  it('puts the limits in one phrase: what, where, how often', () => {
    const limited = grant({ methods: ['GET', 'POST'], pathPrefix: '/v1/orders', rateLimitPerMinute: 60 });
    expect(hasLimits(limited)).toBe(true);
    expect(accessSummary(limited, en.t, en.tc)).toBe('GET, POST · under /v1/orders · 60/min');
  });

  it('mentions GraphQL scope and a refusal to act as the account', () => {
    const limited = grant({ graphqlOperations: ['QUERY'], graphqlRootFields: ['orders', 'user'], allowAccountIdentity: false });
    expect(accessSummary(limited, en.t, en.tc)).toBe('GraphQL: query · 2 fields · as the service only');
  });
});
