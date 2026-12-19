import { describe, expect, it } from 'vitest';

import type { Provider } from '../api';

import { holdsSecret, lacksSecret, secretLabel, secretPlaceholder, signInNeedsClient } from './secret';

describe('what the console calls a secret', () => {
  it('names a pair as a pair, and shows its shape', () => {
    expect(secretLabel('BEARER')).toBe('common.secret.token');
    expect(secretLabel('API_KEY_QUERY')).toBe('common.secret.key');
    expect(secretLabel('BASIC')).toBe('common.secret.basic');
    expect(secretLabel('OAUTH2_CLIENT_CREDENTIALS')).toBe('common.secret.client');
    expect(secretLabel('HMAC_SIGNATURE')).toBe('common.secret.signing');
    expect(secretPlaceholder('BASIC')).toBe('username:password');
    expect(secretPlaceholder('BEARER')).toBeUndefined();
  });
});

describe('lacksSecret', () => {
  it('is true only when the account holds no working secret for an API that stores one', () => {
    expect(lacksSecret({ authType: 'NONE' }, undefined)).toBe(false);
    expect(lacksSecret({ authType: 'BEARER' }, undefined)).toBe(true);
    expect(lacksSecret({ authType: 'BEARER' }, { status: 'ready' })).toBe(false);
    expect(lacksSecret({ authType: 'BEARER' }, { status: 'awaiting_secret' })).toBe(true);
    expect(lacksSecret({ authType: 'BEARER' }, { status: 'expired' })).toBe(true);
  });

  it('agrees with holdsSecret on a record that predates statuses', () => {
    expect(holdsSecret(undefined)).toBe(false);
    expect(holdsSecret({})).toBe(true);
    expect(holdsSecret({ status: 'awaiting_secret' })).toBe(false);
  });
});

describe('signInNeedsClient', () => {
  const base = { authType: 'BEARER', connectionAuthorizationUrl: 'https://accounts.example/authorize' } as Provider;

  it('asks for an OAuth client of its own only where sign-in cannot reuse the stored one', () => {
    expect(signInNeedsClient(base)).toBe(true);
    expect(signInNeedsClient({ ...base, authType: 'OAUTH2_CLIENT_CREDENTIALS' })).toBe(false);
    expect(signInNeedsClient({ ...base, authType: 'NONE' })).toBe(false);
    expect(signInNeedsClient({ ...base, connectionAuthorizationUrl: undefined })).toBe(false);
  });
});
