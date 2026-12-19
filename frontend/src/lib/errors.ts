import { useCallback } from 'react';
import { ApiError } from '../api';
import { useI18n } from '../i18n';

/**
 * Turns any thrown value into a sentence the reader can act on: the failures Janus recognises are
 * translated, the backend's own explanation of a refused entry is passed through, and anything else
 * is said plainly, with no status code.
 *
 * Memoised on the active locale: callers put it in dependency lists.
 */
export function useErrorMessage() {
  const { t } = useI18n();
  return useCallback(
    (error: unknown): string => {
      if (error instanceof ApiError) {
        if (error.code === 'OFFLINE') return t('common.error.unreachable');
        if (error.code === 'THROTTLED') return t('common.error.throttled');
        // A 4xx carries the backend's sentence about what was wrong with the entry; a 5xx carries
        // nothing the reader can use.
        if (error.status >= 400 && error.status < 500 && error.message && !/^Request failed/.test(error.message)) {
          return error.message;
        }
      }
      return t('common.error.generic');
    },
    [t],
  );
}

export const isAuthError = (error: unknown) => error instanceof ApiError && error.code === 'AUTH_REQUIRED';

export const isNotFound = (error: unknown) => error instanceof ApiError && error.status === 404;
