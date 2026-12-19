import type { AuthType } from '../../api';
import type { MessageKey } from '../../i18n';
import type { Api } from '../../lib/domain';

/**
 * What the stored value is called, per way of sending it. A field labelled "secret" over a box that
 * wants `client_id:client_secret` is how somebody pastes half of what is needed.
 */
export function secretLabel(authType: AuthType): MessageKey {
  switch (authType) {
    case 'BASIC':
      return 'apis.secret.labelBasic';
    case 'OAUTH2_CLIENT_CREDENTIALS':
      return 'apis.secret.labelClient';
    case 'HMAC_SIGNATURE':
      return 'apis.secret.labelSigning';
    case 'API_KEY_HEADER':
    case 'API_KEY_QUERY':
      return 'apis.secret.labelKey';
    default:
      return 'apis.secret.labelToken';
  }
}

/** The shape of the value, where it is a pair rather than one string. */
export function secretPlaceholder(authType: AuthType): string | undefined {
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

/** Whether the account already holds a value for this API, as opposed to a record still waiting for one. */
export const holdsSecret = (api: Pick<Api, 'credential'>) => Boolean(api.credential) && (api.credential?.status ?? 'ready') === 'ready';
