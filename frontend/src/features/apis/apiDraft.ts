import type {
  AuthType,
  Provider,
  ProviderInput,
  SignatureAlgorithm,
  SignatureEncoding,
  TokenClientAuth,
} from '../../api';

/**
 * The one description of an API's destination, whichever panel writes it: "Add an API" and the
 * Destination editor hold the same draft and send the same input. The endpoint replaces the whole
 * record, so everything is sent on every save: a field left out is a field cleared.
 */

export type Signing = {
  algorithm: SignatureAlgorithm;
  template: string;
  encoding: SignatureEncoding;
  signatureHeader: string;
  signatureParameter: string;
  timestampHeader: string;
  timestampParameter: string;
};

export type ApiDraft = {
  name: string;
  slug: string;
  baseUrl: string;
  enabled: boolean;
  allowPrivateDestination: boolean;
  authType: AuthType;
  headerName: string;
  queryParameter: string;
  tokenUrl: string;
  tokenScopes: string;
  tokenClientAuth: TokenClientAuth;
  clientIdHeader: string;
  signing: Signing;
  /** Whether this API also lets an account holder connect theirs, beside whatever it presents. */
  connectable: boolean;
  connectionAuthorizationUrl: string;
  connectionTokenUrl: string;
  connectionScopes: string;
  connectionClientAuth: TokenClientAuth;
  cacheEnabled: boolean;
  cacheTtlSeconds: number;
  normalizeJson: boolean;
  jsonArrayPaths: string;
  graphql: boolean;
  graphqlPath: string;
  graphqlMaxDepth: number;
  graphqlMaxAliases: number;
  rateLimitPerMinute: number;
  rateLimitBurst: number;
};

export type SetDraft = (patch: Partial<ApiDraft>) => void;

/** What a new API starts as: the backend's own defaults, stated rather than left implicit. */
export const NEW_API: ApiDraft = {
  name: '',
  slug: '',
  baseUrl: '',
  enabled: true,
  allowPrivateDestination: false,
  authType: 'BEARER',
  headerName: 'X-Api-Key',
  queryParameter: 'api_key',
  tokenUrl: '',
  tokenScopes: '',
  // Basic is what the spec requires of every server, so it is the default.
  tokenClientAuth: 'BASIC',
  clientIdHeader: '',
  signing: {
    algorithm: 'HMAC_SHA256',
    template: '',
    encoding: 'HEX',
    signatureHeader: '',
    signatureParameter: '',
    timestampHeader: '',
    timestampParameter: '',
  },
  connectable: false,
  connectionAuthorizationUrl: '',
  connectionTokenUrl: '',
  connectionScopes: '',
  connectionClientAuth: 'BASIC',
  cacheEnabled: true,
  cacheTtlSeconds: 0,
  normalizeJson: false,
  jsonArrayPaths: '',
  graphql: false,
  graphqlPath: '/graphql',
  graphqlMaxDepth: 0,
  graphqlMaxAliases: 0,
  rateLimitPerMinute: 0,
  rateLimitBurst: 0,
};

export function draftFrom(provider: Provider): ApiDraft {
  return {
    name: provider.name,
    slug: provider.slug,
    baseUrl: provider.baseUrl,
    enabled: provider.enabled,
    allowPrivateDestination: provider.allowPrivateDestination,
    authType: provider.authType,
    // A signed API's key header is optional, so an absent one stays absent rather than defaulted.
    headerName:
      provider.headerName ?? (provider.authType === 'HMAC_SIGNATURE' ? '' : NEW_API.headerName),
    queryParameter: provider.queryParameter ?? NEW_API.queryParameter,
    tokenUrl: provider.tokenUrl ?? '',
    tokenScopes: provider.tokenScopes ?? '',
    tokenClientAuth: provider.tokenClientAuth ?? 'BASIC',
    clientIdHeader: provider.clientIdHeader ?? '',
    signing: {
      algorithm: provider.signatureAlgorithm ?? 'HMAC_SHA256',
      template: provider.signatureTemplate ?? '',
      encoding: provider.signatureEncoding ?? 'HEX',
      signatureHeader: provider.signatureHeader ?? '',
      signatureParameter: provider.signatureParameter ?? '',
      timestampHeader: provider.timestampHeader ?? '',
      timestampParameter: provider.timestampParameter ?? '',
    },
    connectable: Boolean(provider.connectionAuthorizationUrl),
    connectionAuthorizationUrl: provider.connectionAuthorizationUrl ?? '',
    connectionTokenUrl: provider.connectionTokenUrl ?? '',
    connectionScopes: provider.connectionScopes ?? '',
    connectionClientAuth: provider.connectionClientAuth ?? 'BASIC',
    cacheEnabled: provider.cacheEnabled ?? true,
    cacheTtlSeconds: provider.cacheTtlSeconds ?? 0,
    normalizeJson: provider.normalizeJson ?? false,
    jsonArrayPaths: provider.jsonArrayPaths ?? '',
    graphql: Boolean(provider.graphqlPath),
    graphqlPath: provider.graphqlPath ?? '/graphql',
    graphqlMaxDepth: provider.graphqlMaxDepth ?? 0,
    graphqlMaxAliases: provider.graphqlMaxAliases ?? 0,
    rateLimitPerMinute: provider.rateLimitPerMinute ?? 0,
    rateLimitBurst: provider.rateLimitBurst ?? 0,
  };
}

const orNull = (value: string) => value.trim() || null;

/**
 * The authentication contract, in the shape both the API and a credential take it. Fields that belong
 * to another strategy are sent as null, which is what the backend clears them with.
 */
export function contractOf(draft: ApiDraft) {
  const { authType, signing } = draft;
  const signs = authType === 'HMAC_SIGNATURE';
  const exchanges = authType === 'OAUTH2_CLIENT_CREDENTIALS';
  return {
    authType,
    headerName: authType === 'API_KEY_HEADER' || signs ? orNull(draft.headerName) : null,
    queryParameter: authType === 'API_KEY_QUERY' ? orNull(draft.queryParameter) : null,
    tokenUrl: exchanges ? orNull(draft.tokenUrl) : null,
    tokenScopes: exchanges ? orNull(draft.tokenScopes) : null,
    tokenClientAuth: exchanges ? draft.tokenClientAuth : null,
    clientIdHeader: exchanges ? orNull(draft.clientIdHeader) : null,
    signatureAlgorithm: signs ? signing.algorithm : null,
    signatureTemplate: signs ? orNull(signing.template) : null,
    signatureEncoding: signs ? signing.encoding : null,
    signatureHeader: signs ? orNull(signing.signatureHeader) : null,
    signatureParameter: signs ? orNull(signing.signatureParameter) : null,
    timestampHeader: signs ? orNull(signing.timestampHeader) : null,
    timestampParameter: signs ? orNull(signing.timestampParameter) : null,
  };
}

/**
 * The whole record. Everything is sent on every save, because the endpoint replaces rather than
 * patches: a field left out is a field cleared.
 */
export function toApiInput(draft: ApiDraft): ProviderInput {
  const { connectable, graphql } = draft;
  return {
    name: draft.name.trim(),
    slug: draft.slug.trim(),
    baseUrl: draft.baseUrl.trim(),
    enabled: draft.enabled,
    allowPrivateDestination: draft.allowPrivateDestination,
    ...contractOf(draft),
    // Cleared as a block when the box is unticked, so withdrawing a connection is one gesture rather
    // than three emptied fields the backend would refuse as half a flow.
    connectionAuthorizationUrl: connectable ? orNull(draft.connectionAuthorizationUrl) : null,
    connectionTokenUrl: connectable ? orNull(draft.connectionTokenUrl) : null,
    connectionScopes: connectable ? orNull(draft.connectionScopes) : null,
    connectionClientAuth: connectable ? draft.connectionClientAuth : null,
    cacheEnabled: draft.cacheEnabled,
    cacheTtlSeconds: draft.cacheTtlSeconds,
    normalizeJson: draft.normalizeJson,
    // The array declaration only means anything while normalisation is on.
    jsonArrayPaths: draft.normalizeJson ? orNull(draft.jsonArrayPaths) : null,
    graphqlPath: graphql ? orNull(draft.graphqlPath) : null,
    graphqlMaxDepth: graphql ? draft.graphqlMaxDepth : 0,
    graphqlMaxAliases: graphql ? draft.graphqlMaxAliases : 0,
    rateLimitPerMinute: draft.rateLimitPerMinute,
    rateLimitBurst: draft.rateLimitBurst,
  };
}

/**
 * The first thing that stops this draft from being saved, as the name of the message that says so,
 * or null when it can be sent. Said on submit rather than by a disabled button: half of these
 * fields sit behind "Advanced", where a greyed-out Save would explain nothing.
 */
export function problemOf(draft: ApiDraft) {
  const { authType, signing } = draft;
  if (draft.name.trim() === '') return 'apis.problem.name' as const;
  if (draft.baseUrl.trim() === '') return 'apis.problem.baseUrl' as const;
  if (draft.slug.trim().length < 3) return 'apis.problem.slug' as const;
  if (authType === 'API_KEY_HEADER' && draft.headerName.trim() === '') return 'apis.problem.headerName' as const;
  if (authType === 'API_KEY_QUERY' && draft.queryParameter.trim() === '') return 'apis.problem.queryParameter' as const;
  if (authType === 'OAUTH2_CLIENT_CREDENTIALS' && draft.tokenUrl.trim() === '') return 'apis.problem.tokenUrl' as const;
  if (authType === 'HMAC_SIGNATURE') {
    if (signing.template.trim() === '') return 'apis.problem.signTemplate' as const;
    if ((signing.signatureHeader.trim() !== '') === (signing.signatureParameter.trim() !== '')) return 'apis.problem.signPlace' as const;
  }
  if (draft.connectable && (draft.connectionAuthorizationUrl.trim() === '' || draft.connectionTokenUrl.trim() === '')) {
    return 'apis.problem.signIn' as const;
  }
  if (draft.graphql && draft.graphqlPath.trim() === '') return 'apis.problem.graphqlPath' as const;
  return null;
}

/**
 * Whether signing in with an account needs an OAuth client of its own. It does not when the API
 * already stores one for the service itself, nor on an open API.
 */
export const signInNeedsClient = (api: { authType: AuthType; connectionAuthorizationUrl?: string | null }) =>
  Boolean(api.connectionAuthorizationUrl) && api.authType !== 'NONE' && api.authType !== 'OAUTH2_CLIENT_CREDENTIALS';
