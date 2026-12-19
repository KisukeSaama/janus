/**
 * The two objects the console shows, derived from the four records the backend stores.
 *
 *   API     = provider + the signed-in account's credential for it. Holds the destination and the secret.
 *   Service = application. Holds its key and the list of APIs it may call.
 *   Access  = grant: one row of that list, with its limits.
 *
 * Everything here is pure and owns no state: pages pass in what the queries returned.
 */
import type { Application, Credential, CredentialInput, Grant, Provider } from '../api';
import type { MessageKey, Translate, TranslateCount } from '../i18n';

import { stageOf } from './expiry';

export type Tone = 'neutral' | 'success' | 'warning' | 'danger';

const DAY = 86_400_000;

/* ── API ────────────────────────────────────────────────────────────────── */

export type ApiState = 'ready' | 'secretMissing' | 'expiresSoon' | 'expired' | 'waitingSignIn' | 'requested' | 'paused';

/** Whether this kind of API stores a secret at all. An open one is ready with nothing to add. */
export const needsSecret = (provider: Pick<Provider, 'authType'>) => provider.authType !== 'NONE';

/**
 * The account's credential for an API. An account may hold several for one API (older records); the
 * one that works is preferred, then the most recent, so the choice does not flicker between renders.
 */
export function credentialFor(providerId: string, credentials: Credential[]): Credential | undefined {
  const rank = (c: Credential) => (c.enabled ? 2 : 0) + ((c.status ?? 'ready') === 'ready' && !c.awaitingAuthorization ? 1 : 0);
  return credentials
    .filter((c) => c.providerId === providerId)
    .sort((a, b) => rank(b) - rank(a) || b.createdAt.localeCompare(a.createdAt))[0];
}

/**
 * The state of an API as the account sees it: is its secret there, and usable.
 *
 * Checked in the order that decides what the reader does next: a paused API, then a secret that is
 * absent or asked for, then a sign-in that is owed, then the date recorded for the secret.
 */
export function apiState(provider: Provider, credential: Credential | undefined, now = Date.now()): ApiState {
  if (!provider.enabled) return 'paused';
  if (!credential) return needsSecret(provider) ? 'secretMissing' : 'ready';
  const status = credential.status ?? (credential.awaitingAuthorization ? 'awaiting_connection' : 'ready');
  if (status === 'awaiting_secret') return credential.requestedAt ? 'requested' : 'secretMissing';
  // A request nobody answered in time: the secret is still missing, and no assistant is waiting.
  if (status === 'expired') return 'secretMissing';
  if (status === 'awaiting_connection' || credential.awaitingAuthorization) return 'waitingSignIn';
  if (!credential.enabled) return 'paused';
  const stage = stageOf(credential.expiresAt, now);
  if (stage === 'EXPIRED') return 'expired';
  if (stage) return 'expiresSoon';
  return 'ready';
}

export const API_STATE_TONE: Record<ApiState, Tone> = {
  ready: 'success',
  secretMissing: 'warning',
  expiresSoon: 'warning',
  expired: 'danger',
  waitingSignIn: 'warning',
  requested: 'warning',
  paused: 'neutral',
};

export const apiStateLabel = (state: ApiState): MessageKey => `common.apiState.${state}`;

export type Api = {
  /** The provider's id: the address of the API page. */
  id: string;
  provider: Provider;
  credential?: Credential;
  state: ApiState;
  /** The services allowed to call it, through this account's accesses. */
  usedBy: number;
};

/** Every API the account can use, catalogue included, by name. */
export function buildApis(providers: Provider[], credentials: Credential[], grants: Grant[], now = Date.now()): Api[] {
  return providers
    .map((provider) => {
      const credential = credentialFor(provider.id, credentials);
      return {
        id: provider.id,
        provider,
        credential,
        state: apiState(provider, credential, now),
        usedBy: new Set(grants.filter((g) => g.providerId === provider.id).map((g) => g.applicationId)).size,
      };
    })
    .sort((a, b) => a.provider.name.localeCompare(b.provider.name));
}

/**
 * What saving a secret for an API sends. The way the secret is presented belongs to the API, so the
 * record repeats it back; `secret` is null for an open API, which stores none.
 */
export function credentialInputFor(provider: Provider, secret: string | null, expiresAt: string | null = null): CredentialInput {
  const open = !needsSecret(provider);
  return {
    name: open ? `${provider.slug}-open` : `${provider.slug}-secret`,
    providerId: provider.id,
    authType: provider.authType,
    headerName: provider.headerName ?? null,
    queryParameter: provider.queryParameter ?? null,
    tokenUrl: provider.tokenUrl ?? null,
    tokenScopes: provider.tokenScopes ?? null,
    tokenClientAuth: provider.tokenClientAuth ?? null,
    clientIdHeader: provider.clientIdHeader ?? null,
    signatureAlgorithm: provider.signatureAlgorithm ?? null,
    signatureTemplate: provider.signatureTemplate ?? null,
    signatureEncoding: provider.signatureEncoding ?? null,
    signatureHeader: provider.signatureHeader ?? null,
    signatureParameter: provider.signatureParameter ?? null,
    timestampHeader: provider.timestampHeader ?? null,
    timestampParameter: provider.timestampParameter ?? null,
    secret: open ? null : secret,
    expiresAt,
    enabled: true,
  };
}

/* ── Service ────────────────────────────────────────────────────────────── */

export type ServiceState = 'active' | 'neverSeen' | 'paused';

/**
 * The state of a service.
 *
 * "Never seen" is what the records can prove: a service registered by an assistant that has not
 * collected its key holds none, so it cannot have called. A page that knows the service's last call
 * (from Activity) passes it: `null` means it looked and found none.
 */
export function serviceState(service: Application, lastCallAt?: string | null): ServiceState {
  if (!service.enabled) return 'paused';
  if (lastCallAt) return 'active';
  if (lastCallAt === null) return 'neverSeen';
  if (service.createdVia === 'mcp' && !service.enrolledAt) return 'neverSeen';
  return 'active';
}

export const SERVICE_STATE_TONE: Record<ServiceState, Tone> = {
  active: 'success',
  neverSeen: 'neutral',
  paused: 'neutral',
};

export const serviceStateLabel = (state: ServiceState): MessageKey => `common.serviceState.${state}`;

/** Whether the key is older than the age Settings asks keys to be rotated at. Zero never flags one. */
export const isKeyOld = (service: Application, keyRotationDays: number, now = Date.now()) =>
  keyRotationDays > 0 && now - new Date(service.apiKeyRotatedAt).getTime() > keyRotationDays * DAY;

/** A service registered by an assistant that has not fetched its key yet. */
export const awaitsKey = (service: Application) => service.createdVia === 'mcp' && !service.enrolledAt;

export const accessesOfService = (serviceId: string, grants: Grant[]) => grants.filter((g) => g.applicationId === serviceId);
export const accessesOfApi = (apiId: string, grants: Grant[]) => grants.filter((g) => g.providerId === apiId);

/* ── Access ─────────────────────────────────────────────────────────────── */

/** Whether an access narrows anything at all. */
export function hasLimits(grant: Grant): boolean {
  return Boolean(
    grant.pathPrefix ||
      grant.methods.length ||
      grant.rateLimitPerMinute > 0 ||
      grant.allowAccountIdentity === false ||
      grant.graphqlOperations?.length ||
      grant.graphqlRootFields?.length,
  );
}

/**
 * The limits of one access in one short phrase: `GET, POST · under /v1/orders · 60/min`, or
 * `No limits`. Parts appear in the order a reader narrows a call: what, where, how often.
 */
export function accessSummary(grant: Grant, t: Translate, tc: TranslateCount): string {
  const parts: string[] = [];
  if (grant.methods.length) parts.push(grant.methods.join(', '));
  if (grant.pathPrefix) parts.push(t('common.access.under', { path: grant.pathPrefix }));
  if (grant.rateLimitPerMinute > 0) parts.push(t('common.access.perMinute', { count: grant.rateLimitPerMinute }));
  if (grant.graphqlOperations?.length) {
    parts.push(t('common.access.graphql', { operations: grant.graphqlOperations.join(', ').toLowerCase() }));
  }
  if (grant.graphqlRootFields?.length) parts.push(tc('common.access.fields', grant.graphqlRootFields.length));
  if (grant.allowAccountIdentity === false) parts.push(t('common.access.serviceOnly'));
  return parts.length ? parts.join(' · ') : t('common.access.noLimits');
}
