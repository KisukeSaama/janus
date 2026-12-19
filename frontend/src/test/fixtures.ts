import { vi } from 'vitest';

import type { Application, Audit, Credential, Grant, Notification, PendingEnrollment, Provider } from '../api';

import { answer } from './render';

/**
 * What the tests of every screen share: realistic records, builders for one-off records, and a
 * stand-in backend. One file, so two screens never disagree on what a service looks like.
 */

const DAY = 86_400_000;
export const ago = (days: number) => new Date(Date.now() - days * DAY).toISOString();

export const ORDERS: Application = {
  id: 's-orders',
  name: 'orders-api',
  description: 'Checkout backend',
  enabled: true,
  allowedOrigins: ['https://shop.example.com'],
  apiKeyRotatedAt: ago(12),
  lastCallAt: ago(0.01),
  createdVia: 'console',
  createdAt: ago(40),
};

export const BILLING: Application = {
  id: 's-billing',
  name: 'billing-worker',
  enabled: true,
  allowedOrigins: [],
  apiKeyRotatedAt: ago(200),
  // Never made a call: the server says so with null.
  lastCallAt: null,
  createdVia: 'console',
  createdAt: ago(300),
};

/** Registered by an assistant, and has not fetched its key yet. */
export const REPORTS: Application = {
  id: 's-reports',
  name: 'reports-bot',
  enabled: true,
  allowedOrigins: [],
  apiKeyRotatedAt: ago(1),
  createdVia: 'mcp',
  enrolledAt: null,
  lastCallAt: null,
  createdAt: ago(1),
};

export const STRIPE: Provider = {
  id: 'p-stripe',
  name: 'Stripe',
  slug: 'stripe',
  baseUrl: 'https://api.stripe.com',
  enabled: true,
  allowPrivateDestination: false,
  cacheEnabled: true,
  cacheTtlSeconds: 0,
  normalizeJson: false,
  rateLimitPerMinute: 0,
  rateLimitBurst: 0,
  authType: 'BEARER',
  activated: true,
  createdAt: ago(60),
};

/** In the catalogue, and this account holds no secret for it. */
export const GITHUB: Provider = {
  ...STRIPE,
  id: 'p-github',
  name: 'GitHub',
  slug: 'github',
  baseUrl: 'https://api.github.com',
  authType: 'API_KEY_HEADER',
  headerName: 'Authorization',
  activated: false,
};

export const STRIPE_SECRET: Credential = {
  id: 'c-stripe',
  name: 'stripe-secret',
  providerId: STRIPE.id,
  providerName: STRIPE.name,
  authType: 'BEARER',
  secretRef: 'secret/janus/c-stripe',
  enabled: true,
  awaitingAuthorization: false,
  status: 'ready',
  createdAt: ago(60),
};

export const ORDERS_STRIPE: Grant = {
  id: 'g-orders-stripe',
  applicationId: ORDERS.id,
  applicationName: ORDERS.name,
  providerId: STRIPE.id,
  providerName: STRIPE.name,
  credentialId: STRIPE_SECRET.id,
  credentialName: STRIPE_SECRET.name,
  enabled: true,
  rateLimitPerMinute: 60,
  rateLimitBurst: 10,
  pathPrefix: '/v1/charges',
  methods: ['GET', 'POST'],
  allowAccountIdentity: true,
  graphqlOperations: [],
  graphqlRootFields: [],
  lastCallAt: ago(0.01),
  createdAt: ago(30),
};

export const CALL: Audit = {
  id: 'e1',
  occurredAt: ago(0.01),
  actorType: 'APPLICATION',
  actorId: ORDERS.id,
  providerId: STRIPE.id,
  action: 'GATEWAY_REQUEST',
  outcome: 'SUCCESS',
  requestMethod: 'POST',
  requestPath: '/gateway/stripe/v1/charges',
  statusCode: 200,
  durationMs: 84,
  correlationId: 'corr-1',
};

/* ── Builders: one record, with only what the test cares about stated ───── */

export const service = (over: Partial<Application> = {}): Application => ({
  id: 's1',
  name: 'orders-api',
  enabled: true,
  allowedOrigins: [],
  apiKeyRotatedAt: new Date().toISOString(),
  createdVia: 'console',
  createdAt: '2026-11-02T09:00:00Z',
  ...over,
});

export const provider = (over: Partial<Provider> = {}): Provider => ({
  id: 'p1',
  name: 'Stripe',
  slug: 'stripe',
  baseUrl: 'https://api.stripe.com',
  enabled: true,
  allowPrivateDestination: false,
  cacheEnabled: true,
  cacheTtlSeconds: 0,
  normalizeJson: false,
  rateLimitPerMinute: 0,
  rateLimitBurst: 0,
  authType: 'BEARER',
  activated: true,
  createdAt: '2026-11-02T09:00:00Z',
  ...over,
});

export const secret = (over: Partial<Credential> = {}): Credential => ({
  id: 'c1',
  name: 'stripe-secret',
  providerId: 'p1',
  providerName: 'Stripe',
  authType: 'BEARER',
  enabled: true,
  awaitingAuthorization: false,
  status: 'ready',
  createdAt: '2026-11-02T09:00:00Z',
  ...over,
});

export const access = (over: Partial<Grant> = {}): Grant => ({
  id: 'g1',
  applicationId: 's1',
  applicationName: 'orders-api',
  providerId: 'p1',
  providerName: 'Stripe',
  credentialId: 'c1',
  credentialName: 'stripe-secret',
  enabled: true,
  rateLimitPerMinute: 0,
  rateLimitBurst: 0,
  methods: [],
  allowAccountIdentity: true,
  createdAt: '2026-11-02T09:00:00Z',
  ...over,
});

/* ── The stand-in backend ───────────────────────────────────────────────── */

export type Backend = {
  services: Application[];
  apis: Provider[];
  secrets: Credential[];
  accesses: Grant[];
  events: Audit[];
  /** Key requests still open on the account's services. */
  enrollments: PendingEnrollment[];
  notifications: Notification[];
  keyRotationDays: number;
  privateDestinations: boolean;
  /** A GET path that fails, to draw an error state. */
  failing: string[];
};

const isGateway = (event: Audit) => event.action.startsWith('GATEWAY_');

/** The journal's filters, applied the way the server applies them: every one that is stated must hold. */
function narrow(events: Audit[], query: URLSearchParams): Audit[] {
  const kind = query.get('kind');
  const q = query.get('q')?.toLowerCase();
  return events.filter(
    (event) =>
      (!kind || (kind === 'gateway') === isGateway(event)) &&
      (!query.get('outcome') || event.outcome === query.get('outcome')) &&
      (!query.get('applicationId') || event.actorId === query.get('applicationId')) &&
      (!query.get('providerId') || event.providerId === query.get('providerId')) &&
      (!q || [event.requestPath, event.detail, event.actorLabel].some((value) => value?.toLowerCase().includes(q))),
  );
}

export type Sent = { method: string; path: string; body: unknown };

/** One page of a paged answer holding everything: what the catalogue and the journal send. */
export const page = <T,>(content: T[], size = 200) => ({ content, page: 0, size, totalElements: content.length, totalPages: 1 });

/**
 * Stands in for the backend. Reads answer from `data`, which a test may change between two reads;
 * writes are recorded in `sent` and answered by `writes['METHOD /path']`, or with an empty 200.
 */
export function backend(initial: Partial<Backend> = {}, writes: Record<string, (body: unknown) => Response> = {}) {
  const data: Backend = {
    services: [ORDERS, BILLING, REPORTS],
    apis: [STRIPE, GITHUB],
    secrets: [STRIPE_SECRET],
    accesses: [ORDERS_STRIPE],
    events: [CALL],
    enrollments: [],
    notifications: [],
    keyRotationDays: 90,
    privateDestinations: false,
    failing: [],
    ...initial,
  };
  const sent: Sent[] = [];
  /** Every read, with its query string: what a test checks a filter against. */
  const asked: string[] = [];
  const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const [path, search = ''] = String(input).replace('/api/admin', '').split('?');
    const query = new URLSearchParams(search);
    const method = (init?.method ?? 'GET').toUpperCase();
    if (method !== 'GET') {
      const body = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
      sent.push({ method, path, body });
      const write = writes[`${method} ${path}`];
      return Promise.resolve(write ? write(body) : answer(200, {}));
    }
    asked.push(search ? `${path}?${search}` : path);
    if (data.failing.includes(path)) return Promise.resolve(answer(500, { title: 'Internal error' }));
    switch (path) {
      case '/applications':
        return Promise.resolve(answer(200, data.services));
      case '/providers':
        return Promise.resolve(answer(200, page(data.apis)));
      case '/credentials':
        return Promise.resolve(answer(200, data.secrets));
      case '/grants':
        return Promise.resolve(answer(200, data.accesses));
      case '/audit-events':
        return Promise.resolve(answer(200, page(narrow(data.events, query), Number(query.get('size') ?? 200))));
      case '/audit-events/summary': {
        const calls = data.events.filter(isGateway);
        return Promise.resolve(answer(200, { calls: calls.length, failed: calls.filter((event) => event.outcome !== 'SUCCESS').length }));
      }
      case '/enrollments':
        return Promise.resolve(answer(200, data.enrollments));
      case '/gateway/traffic':
        return Promise.resolve(
          answer(200, {
            cache: { enabled: true, entries: 1204, bytes: 52_428_800, maxEntries: 10_000, maxBytes: 268_435_456, stores: 3000, evictions: 12, outcomes: {}, hitRatio: 0.42 },
            authorization: { enabled: true, providers: 2, grants: 1, hitRatio: 0.9 },
            cooldowns: [],
          }),
        );
      case '/notifications':
        return Promise.resolve(answer(200, { items: data.notifications, unread: data.notifications.length }));
      case '/settings':
        return Promise.resolve(answer(200, { keyRotationDays: data.keyRotationDays, updatedAt: ago(1) }));
      case '/providers/capabilities':
        return Promise.resolve(answer(200, { privateDestinations: data.privateDestinations }));
      case '/oauth/callback':
        return Promise.resolve(answer(200, { url: 'https://janus.example.com/oauth/callback', configured: true }));
      default:
        return Promise.resolve(answer(404, { detail: 'Not found' }));
    }
  });
  vi.stubGlobal('fetch', fetchMock);
  return { data, sent, asked, fetchMock };
}
