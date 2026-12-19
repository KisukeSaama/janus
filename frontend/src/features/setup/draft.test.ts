import { describe, expect, it } from 'vitest';

import { draftErrors, lacksSecret, NEW_API, toProviderInput } from './draft';

const base = { ...NEW_API, name: 'Kraken', baseUrl: 'https://api.kraken.example' };

describe('the draft of a new API', () => {
  it('is refused without a name long enough for an address, or without a real URL', () => {
    expect(draftErrors({ ...NEW_API, name: 'é!', baseUrl: 'api.example.com' })).toEqual({ name: 'setup.api.nameShort', baseUrl: 'setup.api.baseUrlInvalid' });
    expect(draftErrors({ ...base, baseUrl: 'ftp://files.example.com' })).toHaveProperty('baseUrl');
    expect(draftErrors(base)).toEqual({});
  });

  it('requires only what the chosen way of identifying needs', () => {
    expect(draftErrors({ ...base, authType: 'API_KEY_HEADER', headerName: ' ' })).toEqual({ headerName: 'setup.api.required' });
    expect(draftErrors({ ...base, authType: 'API_KEY_QUERY', queryParameter: '' })).toEqual({ queryParameter: 'setup.api.required' });
    expect(draftErrors({ ...base, authType: 'OAUTH2_CLIENT_CREDENTIALS' })).toEqual({ tokenUrl: 'setup.api.baseUrlInvalid' });
    expect(draftErrors({ ...base, authType: 'HMAC_SIGNATURE', signatureHeader: '' })).toEqual({ signatureTemplate: 'setup.api.required', signatureHeader: 'setup.api.required' });
    expect(draftErrors({ ...base, authType: 'NONE' })).toEqual({});
  });

  it('sends the settings of the chosen way and nulls the others', () => {
    const signed = toProviderInput({ ...base, authType: 'HMAC_SIGNATURE', signatureTemplate: '{timestamp}{path}', keyHeader: 'API-Key', timestampHeader: 'API-Nonce' });
    expect(signed).toMatchObject({
      slug: 'kraken',
      authType: 'HMAC_SIGNATURE',
      headerName: 'API-Key',
      signatureAlgorithm: 'HMAC_SHA256',
      signatureEncoding: 'HEX',
      signatureTemplate: '{timestamp}{path}',
      signatureHeader: 'X-Signature',
      timestampHeader: 'API-Nonce',
      queryParameter: null,
      tokenUrl: null,
    });

    const exchanged = toProviderInput({ ...base, authType: 'OAUTH2_CLIENT_CREDENTIALS', tokenUrl: ' https://auth.example/token ', tokenScopes: '' });
    expect(exchanged).toMatchObject({ tokenUrl: 'https://auth.example/token', tokenScopes: null, tokenClientAuth: 'BASIC', headerName: null, signatureTemplate: null });

    // The default header of an API key does not leak onto a bearer API.
    expect(toProviderInput(base)).toMatchObject({ authType: 'BEARER', headerName: null, queryParameter: null, tokenClientAuth: null });
  });
});

describe('lacksSecret', () => {
  it('is true only when the account holds no working secret for an API that stores one', () => {
    expect(lacksSecret({ authType: 'NONE' }, undefined)).toBe(false);
    expect(lacksSecret({ authType: 'BEARER' }, undefined)).toBe(true);
    const held = { status: 'ready' } as Parameters<typeof lacksSecret>[1];
    expect(lacksSecret({ authType: 'BEARER' }, held)).toBe(false);
    expect(lacksSecret({ authType: 'BEARER' }, { ...held!, status: 'awaiting_secret' })).toBe(true);
    expect(lacksSecret({ authType: 'BEARER' }, { ...held!, status: 'expired' })).toBe(true);
  });
});
