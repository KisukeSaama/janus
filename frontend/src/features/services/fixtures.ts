import { vi } from 'vitest';

import type { Application, Audit, Credential, Grant, Notification, Provider } from '../../api';
import { answer } from '../../test/render';

/** What the tests of the Service and API screens share: realistic records and a stand-in backend. */

const DAY = 86_400_000;
export const ago = (days: number) => new Date(Date.now() - days * DAY).toISOString();

export const ORDERS: Application = {
  id: 's-orders',
  name: 'orders-api',
  description: 'Checkout backend',
  enabled: true,
  allowedOrigins: ['https://shop.example.com'],
  apiKeyRotatedAt: ago(12),
  createdVia: 'console',
  createdAt: ago(40),
};

export const BILLING: Application = {
  id: 's-billing',
  name: 'billing-worker',
  enabled: true,
  allowedOrigins: [],
  apiKeyRotatedAt: ago(200),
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
  createdAt: ago(30),
};

export const CALL: Audit & { providerId: string } = {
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
  correlationId: 'corr-1',
};

export type Backend = {
  services: Application[];
  apis: Provider[];
  secrets: Credential[];
  accesses: Grant[];
  events: Audit[];
  notifications: Notification[];
  keyRotationDays: number;
  privateDestinations: boolean;
  /** A GET path that fails, to draw an error state. */
  failing: string[];
};

export type Sent = { method: string; path: string; body: unknown };

const page = <T,>(content: T[]) => ({ content, page: 0, size: 200, totalElements: content.length, totalPages: 1 });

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
    notifications: [],
    keyRotationDays: 90,
    privateDestinations: false,
    failing: [],
    ...initial,
  };
  const sent: Sent[] = [];
  const fetchMock = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
    const [path] = String(input).replace('/api/admin', '').split('?');
    const method = (init?.method ?? 'GET').toUpperCase();
    if (method !== 'GET') {
      const body = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
      sent.push({ method, path, body });
      const write = writes[`${method} ${path}`];
      return Promise.resolve(write ? write(body) : answer(200, {}));
    }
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
        return Promise.resolve(answer(200, page(data.events)));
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
  return { data, sent, fetchMock };
}
