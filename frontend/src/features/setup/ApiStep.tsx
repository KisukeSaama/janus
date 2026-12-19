import { useState } from 'react';

import { useStartAuthorization } from '../../api';
import { leaveFor } from '../../app/routes';
import { Badge, Button, Checkbox, EmptyState, Field, Input, Note, RadioList, SearchInput, SecretField, SegmentedControl, Select } from '../../components';
import type { SecretInput } from '../../hooks/useSecretInput';
import { useI18n } from '../../i18n';
import { API_STATE_TONE, apiStateLabel, type Api } from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';
import { gatewayPath, toSlug } from '../../lib/gateway';
import { AUTH_TYPES, lacksSecret, secretLabel, secretPlaceholder, signInNeedsClient } from '../../lib/secret';

import type { ApiDraft, DraftErrors } from './draft';

export type ApiMode = 'catalogue' | 'new';

/** How many matches the list shows before it asks for a narrower search. */
const SHOWN = 8;

export type ApiStepProps = {
  /** Only an administrator may add an API to the shared catalogue; everybody else picks. */
  admin: boolean;
  apis: Api[];
  mode: ApiMode;
  onMode: (mode: ApiMode) => void;
  search: string;
  onSearch: (search: string) => void;
  picked?: Api;
  onPick: (id: string) => void;
  draft: ApiDraft;
  onDraft: (patch: Partial<ApiDraft>) => void;
  /** Whether this deployment lets an API live on the local network. */
  allowLocal: boolean;
  secret: SecretInput;
  signInClient: SecretInput;
  /** Set once "Continue" was pressed on an incomplete step: from then on each gap says so. */
  checked: boolean;
  errors: DraftErrors;
};

/** Step 1: the API, from the catalogue or new, then its secret when the account holds none. */
export function ApiStep(props: ApiStepProps) {
  const { t } = useI18n();
  const { admin, apis, mode, onMode } = props;

  if (!admin && apis.length === 0) return <EmptyState>{t('setup.api.empty')}</EmptyState>;

  return (
    <>
      {admin && apis.length > 0 && (
        <SegmentedControl
          label={t('setup.api.source')}
          value={mode}
          onChange={onMode}
          options={[
            { value: 'catalogue', label: t('setup.api.catalogue') },
            { value: 'new', label: t('setup.api.create') },
          ]}
        />
      )}
      {mode === 'new' ? <NewApi {...props} /> : <Catalogue {...props} />}
    </>
  );
}

function Catalogue({ apis, search, onSearch, picked, onPick, secret, signInClient, checked }: ApiStepProps) {
  const { t, tc } = useI18n();
  const describe = useErrorMessage();
  const authorize = useStartAuthorization();
  const [signInError, setSignInError] = useState('');

  const needle = search.trim().toLowerCase();
  const matches = needle ? apis.filter((api) => `${api.provider.name} ${api.provider.slug} ${api.provider.baseUrl}`.toLowerCase().includes(needle)) : apis;
  // What is chosen stays in sight, whatever the search then narrows to.
  const shown = matches.slice(0, SHOWN);
  if (picked && !shown.some((api) => api.id === picked.id)) shown.unshift(picked);
  const hidden = matches.filter((api) => !shown.includes(api)).length;

  const asksSecret = picked ? lacksSecret(picked.provider, picked.credential) : false;

  async function signIn() {
    if (!picked?.credential) return;
    setSignInError('');
    try {
      const started = await authorize.mutateAsync(picked.credential.id);
      leaveFor(started.authorizationUrl);
    } catch (x) {
      setSignInError(describe(x));
    }
  }

  return (
    <>
      <SearchInput block value={search} onChange={onSearch} label={t('setup.api.search')} placeholder={t('setup.api.searchPlaceholder')} />

      {shown.length === 0 ? (
        <p className="t-muted">{t('setup.api.none')}</p>
      ) : (
        <RadioList
          label={t('setup.api.list')}
          name="setup-api"
          value={picked?.id ?? ''}
          onChange={onPick}
          options={shown.map((api) => ({
            value: api.id,
            title: api.provider.name,
            meta: <span className="t-code">{gatewayPath(api.provider.slug)}</span>,
            badge: <Badge tone={API_STATE_TONE[api.state]}>{t(apiStateLabel(api.state))}</Badge>,
          }))}
        />
      )}
      {hidden > 0 && <p className="t-meta">{tc('setup.api.more', hidden)}</p>}

      {checked && !picked && (
        <Note tone="danger" role="alert">
          {t('setup.api.choose')}
        </Note>
      )}

      {picked && asksSecret && (
        <>
          <SecretField
            // A secret belongs to one API: choosing another starts an empty field.
            key={picked.id}
            label={t(secretLabel(picked.provider.authType))}
            placeholder={secretPlaceholder(picked.provider.authType)}
            help={t('common.secret.hidden')}
            error={checked && !secret.filled ? t('common.secret.required') : undefined}
            {...secret.field}
          />
          {signInNeedsClient(picked.provider) && (
            <SecretField
              key={`${picked.id}-sign-in`}
              label={t('common.secret.signInClient')}
              placeholder="client_id:client_secret"
              help={t('setup.api.signInClientHelp')}
              optional
              {...signInClient.field}
            />
          )}
        </>
      )}

      {picked?.state === 'waitingSignIn' && picked.credential && (
        <Note tone="warning" role="note">
          <div className="flex flex-col items-start gap-2">
            {t('common.signIn.waiting', { name: picked.provider.name })}
            <Button onClick={() => void signIn()} loading={authorize.isPending}>
              {t('common.signIn.at', { name: picked.provider.name })}
            </Button>
          </div>
        </Note>
      )}
      {signInError && (
        <Note tone="danger" role="alert">
          {signInError}
        </Note>
      )}
    </>
  );
}

function NewApi({ draft, onDraft, allowLocal, secret, checked, errors }: ApiStepProps) {
  const { t, tEnum } = useI18n();
  const { authType } = draft;
  const slug = toSlug(draft.name);
  const error = (field: keyof ApiDraft) => (checked && errors[field] ? t(errors[field]) : undefined);
  const text = (field: 'name' | 'baseUrl' | 'headerName' | 'queryParameter' | 'tokenUrl' | 'tokenScopes' | 'signatureTemplate' | 'signatureHeader' | 'keyHeader' | 'timestampHeader') => ({
    value: draft[field],
    onChange: (e: { target: { value: string } }) => onDraft({ [field]: e.target.value }),
    autoComplete: 'off',
    spellCheck: false,
  });

  return (
    <>
      <Field label={t('apis.field.name')} error={error('name')} help={slug.length >= 3 ? t('apis.field.slugHelp', { path: gatewayPath(slug) }) : undefined}>
        <Input placeholder="Stripe" {...text('name')} />
      </Field>
      <Field label={t('apis.field.baseUrl')} error={error('baseUrl')}>
        <Input code type="url" inputMode="url" placeholder="https://api.stripe.com" {...text('baseUrl')} />
      </Field>
      {allowLocal && <Checkbox label={t('apis.advanced.private')} checked={draft.local} onChange={(e) => onDraft({ local: e.target.checked })} />}
      <Field label={t('apis.field.authType')}>
        <Select
          value={authType}
          onChange={(e) => onDraft({ authType: e.target.value as ApiDraft['authType'] })}
          options={AUTH_TYPES.map((value) => ({ value, label: tEnum('common.authType', value) }))}
        />
      </Field>

      {authType === 'API_KEY_HEADER' && (
        <Field label={t('apis.field.headerName')} error={error('headerName')}>
          <Input code {...text('headerName')} />
        </Field>
      )}
      {authType === 'API_KEY_QUERY' && (
        <Field label={t('apis.field.queryParameter')} error={error('queryParameter')}>
          <Input code {...text('queryParameter')} />
        </Field>
      )}
      {authType === 'OAUTH2_CLIENT_CREDENTIALS' && (
        <>
          <Field label={t('apis.field.tokenUrl')} error={error('tokenUrl')}>
            <Input code type="url" inputMode="url" placeholder="https://auth.example.com/oauth/token" {...text('tokenUrl')} />
          </Field>
          <Field label={t('apis.field.scopes')} optional>
            <Input code placeholder="read:orders" {...text('tokenScopes')} />
          </Field>
        </>
      )}
      {authType === 'HMAC_SIGNATURE' && (
        <>
          <Field label={t('apis.field.signTemplate')} help={t('apis.field.signTemplateHelp')} error={error('signatureTemplate')}>
            <Input code placeholder="{timestamp}{method}{path}{body}" {...text('signatureTemplate')} />
          </Field>
          <div className="grid grid-cols-2 gap-4">
            <Field label={t('apis.field.signAlgorithm')}>
              <Select
                value={draft.signatureAlgorithm}
                onChange={(e) => onDraft({ signatureAlgorithm: e.target.value as ApiDraft['signatureAlgorithm'] })}
                options={[
                  { value: 'HMAC_SHA256', label: 'HMAC-SHA256' },
                  { value: 'HMAC_SHA512', label: 'HMAC-SHA512' },
                ]}
              />
            </Field>
            <Field label={t('apis.field.signEncoding')}>
              <Select
                value={draft.signatureEncoding}
                onChange={(e) => onDraft({ signatureEncoding: e.target.value as ApiDraft['signatureEncoding'] })}
                options={[
                  { value: 'HEX', label: t('apis.field.signHex') },
                  { value: 'BASE64', label: 'Base64' },
                ]}
              />
            </Field>
          </div>
          <Field label={t('apis.field.signHeader')} error={error('signatureHeader')}>
            <Input code {...text('signatureHeader')} />
          </Field>
          <div className="grid grid-cols-2 gap-4">
            <Field label={t('apis.field.keyHeader')} optional>
              <Input code placeholder="X-Api-Key" {...text('keyHeader')} />
            </Field>
            <Field label={t('apis.field.timestampHeader')} optional>
              <Input code placeholder="X-Timestamp" {...text('timestampHeader')} />
            </Field>
          </div>
        </>
      )}

      {authType !== 'NONE' && (
        <SecretField
          label={t(secretLabel(authType))}
          placeholder={secretPlaceholder(authType)}
          help={t('common.secret.hidden')}
          error={checked && !secret.filled ? t('common.secret.required') : undefined}
          {...secret.field}
        />
      )}
    </>
  );
}
