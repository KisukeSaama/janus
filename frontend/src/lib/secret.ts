/**
 * What the console says about the value an API stores, wherever one is typed: the setup flow, the
 * API page, the page an assistant's request leads to. One wording for one thing.
 */
import type { AuthType, Credential, Provider } from '../api';
import type { MessageKey } from '../i18n';

/** In the order a reader is likely to need them; "no secret" last, as the one that asks nothing. */
export const AUTH_TYPES: AuthType[] = ['BEARER', 'API_KEY_HEADER', 'API_KEY_QUERY', 'BASIC', 'OAUTH2_CLIENT_CREDENTIALS', 'HMAC_SIGNATURE', 'NONE'];

/**
 * What the stored value is called, per way of sending it. A field labelled "secret" over a box that
 * wants `client_id:client_secret` is how somebody pastes half of what is needed.
 */
export function secretLabel(authType: AuthType | (string & {})): MessageKey {
  switch (authType) {
    case 'BASIC':
      return 'common.secret.basic';
    case 'OAUTH2_CLIENT_CREDENTIALS':
      return 'common.secret.client';
    case 'HMAC_SIGNATURE':
      return 'common.secret.signing';
    case 'API_KEY_HEADER':
    case 'API_KEY_QUERY':
      return 'common.secret.key';
    default:
      return 'common.secret.token';
  }
}

/** The shape of the value, where it is a pair rather than one string. Not translated: it is syntax. */
export function secretPlaceholder(authType: AuthType | (string & {})): string | undefined {
  switch (authType) {
    case 'BASIC':
      return 'username:password';
    case 'OAUTH2_CLIENT_CREDENTIALS':
      return 'client_id:client_secret';
    case 'HMAC_SIGNATURE':
      return 'key:secret';
    default:
      return undefined;
  }
}

/** Whether the account already holds a value for an API, as opposed to a record still waiting for one. */
export const holdsSecret = (credential: Pick<Credential, 'status'> | undefined) => Boolean(credential) && (credential?.status ?? 'ready') === 'ready';

/**
 * Whether the account still has to type a secret for an API: it stores one, and the account holds
 * none that works: no record, one an assistant asked for, or a request that lapsed.
 */
export function lacksSecret(provider: Pick<Provider, 'authType'>, credential: Pick<Credential, 'status'> | undefined): boolean {
  if (provider.authType === 'NONE') return false;
  return !credential || credential.status === 'awaiting_secret' || credential.status === 'expired';
}

/**
 * Whether signing in with an account needs an OAuth client of its own. It does not when the API
 * already stores one for the service itself, nor on an open API.
 */
export const signInNeedsClient = (api: { authType: AuthType; connectionAuthorizationUrl?: string | null }) =>
  Boolean(api.connectionAuthorizationUrl) && api.authType !== 'NONE' && api.authType !== 'OAUTH2_CLIENT_CREDENTIALS';
