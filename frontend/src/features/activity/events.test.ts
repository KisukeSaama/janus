import { describe, expect, it } from 'vitest';

import type { Audit } from '../../api';

import { isCall, parseDetail, periodStart, toneOf } from './events';

const CALL: Audit = {
  id: 'e1',
  occurredAt: '2026-12-19T10:00:00Z',
  actorType: 'APPLICATION',
  actorId: 's1',
  action: 'GATEWAY_REQUEST',
  outcome: 'SUCCESS',
  providerId: 'p1',
  requestMethod: 'GET',
  requestPath: '/v1/orders',
  statusCode: 200,
  detail: 'HIT',
  correlationId: 'corr-1',
};

describe('parseDetail', () => {
  it('reads the cache outcome, the retries and the note of a served call', () => {
    expect(parseDetail('HIT')).toEqual({ cache: 'HIT' });
    expect(parseDetail('MISS, 3 attempts, xml')).toEqual({ cache: 'MISS', attempts: 3, note: 'xml' });
  });

  it('reads a GraphQL operation whose root fields contain commas', () => {
    expect(parseDetail('graphql query Orders [orders,customers]; mutation [pay], BYPASS')).toEqual({
      graphql: 'query Orders [orders,customers]; mutation [pay]',
      cache: 'BYPASS',
    });
    expect(parseDetail('graphql, persisted query not read, MISS')).toEqual({ graphql: 'persisted query', cache: 'MISS' });
  });

  it('keeps a refusal’s reason whole, commas included', () => {
    expect(parseDetail('This service may not call that path, or that method')).toEqual({
      note: 'This service may not call that path, or that method',
    });
    expect(parseDetail('graphql query [a], Mutations are not allowed')).toEqual({ graphql: 'query [a]', note: 'Mutations are not allowed' });
    expect(parseDetail(undefined)).toEqual({});
  });
});

describe('what the screen works out itself', () => {
  it('tell a call from a change', () => {
    expect(isCall(CALL)).toBe(true);
    expect(isCall({ ...CALL, action: 'GATEWAY_AUTHENTICATION' })).toBe(true);
    expect(isCall({ ...CALL, action: 'APPLICATION_CREATED' })).toBe(false);
  });

  it('give a period its lower bound, and none to "all"', () => {
    const now = Date.parse('2026-12-19T12:00:00Z');
    expect(periodStart('24h', now)).toBe('2026-12-18T12:00:00.000Z');
    expect(periodStart('all', now)).toBeUndefined();
  });

  it('read an outcome this console does not know as neutral', () => {
    expect(toneOf('DENIED')).toBe('danger');
    expect(toneOf('constructor')).toBe('neutral');
  });
});
