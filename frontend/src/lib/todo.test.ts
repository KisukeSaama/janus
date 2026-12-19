import { describe, expect, it } from 'vitest';

import type { Application, Credential, Grant, Provider } from '../api';

import { deriveTodo } from './todo';

const NOW = new Date('2026-12-19T12:00:00Z').getTime();
const DAY = 86_400_000;
const inDays = (days: number) => new Date(NOW + days * DAY).toISOString();

const provider = (id: string, name: string, over: Partial<Provider> = {}): Provider =>
  ({ id, name, slug: id, enabled: true, authType: 'BEARER', ...over }) as Provider;
const credential = (providerId: string, over: Partial<Credential> = {}): Credential =>
  ({
    id: `c-${providerId}`,
    providerId,
    enabled: true,
    awaitingAuthorization: false,
    status: 'ready',
    createdAt: '2026-01-01T00:00:00Z',
    ...over,
  }) as Credential;
const service = (id: string, over: Partial<Application> = {}): Application =>
  ({ id, name: id, enabled: true, apiKeyRotatedAt: inDays(-10), createdVia: 'console', ...over }) as Application;
const grant = (applicationId: string, providerId: string): Grant =>
  ({ id: `${applicationId}-${providerId}`, applicationId, providerId, methods: [], enabled: true }) as unknown as Grant;

const derive = (over: Partial<Parameters<typeof deriveTodo>[0]>) =>
  deriveTodo({ services: [], providers: [], credentials: [], grants: [], ...over }, NOW);

describe('deriveTodo', () => {
  it('is empty when nothing is waiting, catalogue APIs the account never touched included', () => {
    expect(
      derive({
        services: [service('billing')],
        providers: [provider('stripe', 'Stripe'), provider('unused', 'Unused')],
        credentials: [credential('stripe')],
        grants: [grant('billing', 'stripe')],
        keyRotationDays: 90,
      }),
    ).toEqual([]);
  });

  it('lists each secret that needs a person, with the place to deal with it', () => {
    const items = derive({
      providers: [
        provider('a', 'Asked'),
        provider('e', 'Expired'),
        provider('m', 'Missing'),
        provider('s', 'Soon'),
        provider('w', 'Waiting'),
      ],
      credentials: [
        credential('a', { status: 'awaiting_secret', requestedAt: inDays(-1), requestExpiresAt: inDays(6) }),
        credential('e', { expiresAt: inDays(-2) }),
        credential('m', { status: 'awaiting_secret' }),
        credential('s', { expiresAt: inDays(4) }),
        credential('w', { status: 'awaiting_connection' }),
      ],
    });

    expect(items.map((i) => [i.kind, i.objectName, i.to])).toEqual([
      ['secretExpired', 'Expired', '/apis/e'],
      ['secretMissing', 'Missing', '/apis/m'],
      ['secretRequested', 'Asked', '/apis/a'],
      ['waitingSignIn', 'Waiting', '/apis/w'],
      ['secretExpiresSoon', 'Soon', '/apis/s'],
    ]);
    expect(items[0]).toMatchObject({ object: 'api', tone: 'danger', verb: 'common.todo.verb.replaceSecret', date: inDays(-2) });
  });

  it('counts a secret missing on an API a service is already allowed to call', () => {
    const items = derive({ providers: [provider('m', 'Missing')], grants: [grant('billing', 'm')] });
    expect(items.map((i) => i.kind)).toEqual(['secretMissing']);
  });

  it('lists a key waiting for approval, a service that never called, and an old key', () => {
    const request = (applicationId: string, status: 'pending' | 'approved') => ({
      applicationId,
      applicationName: applicationId,
      status,
      requestedAt: inDays(-0.01),
      expiresAt: inDays(0.01),
      requesterAddress: '10.0.0.7',
    });
    const items = derive({
      services: [
        service('asking', { lastCallAt: inDays(-3) }),
        service('answered', { lastCallAt: inDays(-3) }),
        service('old', { apiKeyRotatedAt: inDays(-120), lastCallAt: inDays(-1) }),
        service('quiet', { lastCallAt: null }),
        service('unknown'),
        service('off', { enabled: false, apiKeyRotatedAt: inDays(-400), lastCallAt: null }),
      ],
      keyRotationDays: 90,
      enrollments: [request('asking', 'pending'), request('answered', 'approved')],
    });

    expect(items.map((i) => [i.kind, i.objectName, i.to])).toEqual([
      // The approval page, never a code: the person types the one their service printed.
      ['keyWaiting', 'asking', '/enroll'],
      ['keyOld', 'old', '/services/old'],
      ['neverSeen', 'quiet', '/services/quiet'],
    ]);
  });

  it('lists a service an assistant added and that never called as never seen, with or without a key request', () => {
    const fresh = service('fresh', { createdVia: 'mcp', enrolledAt: null, lastCallAt: null });
    expect(derive({ services: [fresh] }).map((i) => i.kind)).toEqual(['neverSeen']);
  });
});
