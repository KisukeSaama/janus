import type { AuthType, ProviderInput, SignatureAlgorithm, SignatureEncoding } from '../../api';
import type { MessageKey } from '../../i18n';
import { toSlug } from '../../lib/gateway';

/**
 * A new API as the setup flow asks for it: where it lives, how it identifies callers, and only the
 * settings that way of identifying needs. Everything else starts at the server's own defaults and is
 * edited on the API's page.
 */
export type ApiDraft = {
  name: string;
  baseUrl: string;
  /** Whether it lives on the local network. Offered only where the deployment allows it. */
  local: boolean;
  authType: AuthType;
  headerName: string;
  queryParameter: string;
  tokenUrl: string;
  tokenScopes: string;
  signatureAlgorithm: SignatureAlgorithm;
  signatureEncoding: SignatureEncoding;
  signatureTemplate: string;
  signatureHeader: string;
  /** The header a signed API wants the key on, when it wants one. */
  keyHeader: string;
  timestampHeader: string;
};

export const NEW_API: ApiDraft = {
  name: '',
  baseUrl: '',
  local: false,
  authType: 'BEARER',
  headerName: 'X-Api-Key',
  queryParameter: 'api_key',
  tokenUrl: '',
  tokenScopes: '',
  signatureAlgorithm: 'HMAC_SHA256',
  signatureEncoding: 'HEX',
  signatureTemplate: '',
  signatureHeader: 'X-Signature',
  keyHeader: '',
  timestampHeader: '',
};

const orNull = (value: string) => value.trim() || null;

const isHttpUrl = (value: string) => {
  try {
    return /^https?:$/.test(new URL(value.trim()).protocol);
  } catch {
    return false;
  }
};

export type DraftErrors = Partial<Record<keyof ApiDraft, MessageKey>>;

/** What stops a draft from being saved, per field. Empty when it can be. */
export function draftErrors(draft: ApiDraft): DraftErrors {
  const errors: DraftErrors = {};
  const required = (field: keyof ApiDraft) => {
    if (String(draft[field]).trim() === '') errors[field] = 'common.error.required';
  };
  // The address of an API is made from its name, and the server wants three characters of it.
  if (toSlug(draft.name).length < 3) errors.name = 'apis.problem.nameShort';
  if (!isHttpUrl(draft.baseUrl)) errors.baseUrl = 'apis.problem.url';
  if (draft.authType === 'API_KEY_HEADER') required('headerName');
  if (draft.authType === 'API_KEY_QUERY') required('queryParameter');
  if (draft.authType === 'OAUTH2_CLIENT_CREDENTIALS' && !isHttpUrl(draft.tokenUrl)) errors.tokenUrl = 'apis.problem.url';
  if (draft.authType === 'HMAC_SIGNATURE') {
    required('signatureTemplate');
    required('signatureHeader');
  }
  return errors;
}

/**
 * The whole record: the endpoint replaces rather than patches, so what this flow does not ask is
 * stated at its default, and what belongs to another way of identifying is sent as null.
 */
export function toProviderInput(draft: ApiDraft): ProviderInput {
  const { authType } = draft;
  const signs = authType === 'HMAC_SIGNATURE';
  const exchanges = authType === 'OAUTH2_CLIENT_CREDENTIALS';
  return {
    name: draft.name.trim(),
    slug: toSlug(draft.name),
    baseUrl: draft.baseUrl.trim(),
    enabled: true,
    allowPrivateDestination: draft.local,
    authType,
    headerName: authType === 'API_KEY_HEADER' ? orNull(draft.headerName) : signs ? orNull(draft.keyHeader) : null,
    queryParameter: authType === 'API_KEY_QUERY' ? orNull(draft.queryParameter) : null,
    tokenUrl: exchanges ? orNull(draft.tokenUrl) : null,
    tokenScopes: exchanges ? orNull(draft.tokenScopes) : null,
    // Basic is what RFC 6749 requires of every server.
    tokenClientAuth: exchanges ? 'BASIC' : null,
    clientIdHeader: null,
    signatureAlgorithm: signs ? draft.signatureAlgorithm : null,
    signatureTemplate: signs ? orNull(draft.signatureTemplate) : null,
    signatureEncoding: signs ? draft.signatureEncoding : null,
    signatureHeader: signs ? orNull(draft.signatureHeader) : null,
    signatureParameter: null,
    timestampHeader: signs ? orNull(draft.timestampHeader) : null,
    timestampParameter: null,
    connectionAuthorizationUrl: null,
    connectionTokenUrl: null,
    connectionScopes: null,
    connectionClientAuth: null,
    cacheEnabled: true,
    cacheTtlSeconds: 0,
    normalizeJson: false,
    jsonArrayPaths: null,
    graphqlPath: null,
    graphqlMaxDepth: 0,
    graphqlMaxAliases: 0,
    rateLimitPerMinute: 0,
    rateLimitBurst: 0,
  };
}
