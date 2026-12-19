import type { Application, Credential, Grant, Provider } from '../../api';

/** Records for the tests of the access panel, the overview and the setup flow. */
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

export const page = <T,>(content: T[]) => ({ content, page: 0, size: 100, totalElements: content.length, totalPages: 1 });
