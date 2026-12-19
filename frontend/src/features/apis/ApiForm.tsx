import { useId, useState, type FormEvent, type ReactNode } from 'react';
import { useQueryClient } from '@tanstack/react-query';

import {
  del,
  keys,
  post,
  useCreateCredential,
  useOAuthCallback,
  useProviderCapabilities,
  useUpdateProvider,
  type AuthType,
  type Provider,
  type SignatureAlgorithm,
  type SignatureEncoding,
  type TokenClientAuth,
} from '../../api';
import { Button, Checkbox, CopyField, Disclosure, Drawer, Field, Input, Note, SecretField, Select, useToast } from '../../components';
import { useSecretInput } from '../../hooks/useSecretInput';
import { useI18n } from '../../i18n';
import { credentialInputFor } from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';
import { NOTICE_DAYS, fromDateInput } from '../../lib/expiry';
import { gatewayPath, toSlug } from '../../lib/gateway';
import { Labelled } from '../services/parts';

import { NEW_API, draftFrom, problemOf, signInNeedsClient, toApiInput, type ApiDraft, type SetDraft, type Signing } from './apiDraft';
import { secretLabel, secretPlaceholder } from './secretWords';

/** In the order a reader is likely to need them; "no secret" last, as the one that asks nothing. */
const AUTH_TYPES: AuthType[] = ['BEARER', 'API_KEY_HEADER', 'API_KEY_QUERY', 'BASIC', 'OAUTH2_CLIENT_CREDENTIALS', 'HMAC_SIGNATURE', 'NONE'];

const number = (value: string) => (value === '' ? 0 : Number(value));

/**
 * Everything a destination is, in one form: the four things every API has, the fields its way of
 * authenticating needs and no others, and the rest behind "Advanced".
 */
function ApiFields({ draft, set, editing, children }: { draft: ApiDraft; set: SetDraft; editing: boolean; /** Shown before "Advanced": the secret of a new API. */ children?: ReactNode }) {
  const { t, tEnum } = useI18n();
  const capabilities = useProviderCapabilities();
  const { authType } = draft;
  const signs = authType === 'HMAC_SIGNATURE';
  const exchanges = authType === 'OAUTH2_CLIENT_CREDENTIALS';
  const advancedInUse =
    editing &&
    (draft.connectable || draft.graphql || draft.normalizeJson || draft.rateLimitPerMinute > 0 || draft.allowPrivateDestination || !draft.enabled || !draft.cacheEnabled);

  return (
    <>
      <Field label={t('apis.field.name')}>
        <Input value={draft.name} onChange={(e) => set({ name: e.target.value })} autoComplete="off" maxLength={120} placeholder="Stripe" />
      </Field>
      <Field label={t('apis.field.baseUrl')}>
        <Input
          code
          type="url"
          inputMode="url"
          value={draft.baseUrl}
          onChange={(e) => set({ baseUrl: e.target.value })}
          autoComplete="off"
          placeholder="https://api.stripe.com"
        />
      </Field>
      <Field label={t('apis.field.slug')} help={t('apis.field.slugHelp', { path: gatewayPath(draft.slug || '<name>') })}>
        <Input code value={draft.slug} onChange={(e) => set({ slug: e.target.value })} autoComplete="off" maxLength={60} placeholder="stripe" />
      </Field>
      <Field label={t('apis.field.authType')}>
        <Select
          value={authType}
          onChange={(e) => set({ authType: e.target.value as AuthType })}
          options={AUTH_TYPES.map((value) => ({ value, label: tEnum('common.authType', value) }))}
        />
      </Field>

      {(authType === 'API_KEY_HEADER' || signs) && (
        <Field label={signs ? t('apis.field.keyHeader') : t('apis.field.headerName')} optional={signs}>
          <Input code value={draft.headerName} onChange={(e) => set({ headerName: e.target.value })} autoComplete="off" placeholder="X-Api-Key" />
        </Field>
      )}
      {authType === 'API_KEY_QUERY' && (
        <Field label={t('apis.field.queryParameter')}>
          <Input code value={draft.queryParameter} onChange={(e) => set({ queryParameter: e.target.value })} autoComplete="off" placeholder="api_key" />
        </Field>
      )}
      {exchanges && (
        <>
          <Field label={t('apis.field.tokenUrl')}>
            <Input
              code
              type="url"
              value={draft.tokenUrl}
              onChange={(e) => set({ tokenUrl: e.target.value })}
              autoComplete="off"
              placeholder="https://auth.example.com/oauth/token"
            />
          </Field>
          <Field label={t('apis.field.scopes')} optional>
            <Input code value={draft.tokenScopes} onChange={(e) => set({ tokenScopes: e.target.value })} autoComplete="off" />
          </Field>
          <Field label={t('apis.field.clientIdHeader')} optional help={t('apis.field.clientIdHeaderHelp')}>
            <Input code value={draft.clientIdHeader} onChange={(e) => set({ clientIdHeader: e.target.value })} autoComplete="off" placeholder="Client-Id" />
          </Field>
          <ClientAuth value={draft.tokenClientAuth} onChange={(tokenClientAuth) => set({ tokenClientAuth })} />
        </>
      )}
      {signs && <SigningFields value={draft.signing} onChange={(signing) => set({ signing })} />}
      {children}

      <Disclosure summary={t('apis.advanced.title')} defaultOpen={advancedInUse}>
        <div className="flex flex-col gap-4">
          {editing && <Checkbox label={t('apis.advanced.enabled')} checked={draft.enabled} onChange={(e) => set({ enabled: e.target.checked })} />}
          {/* Offered where the deployment allows it, and kept wherever it is already set: a deployment
              that withdraws the option must not leave a box the form would silently untick. */}
          {(capabilities.data?.privateDestinations || draft.allowPrivateDestination) && (
            <Checkbox
              label={t('apis.advanced.private')}
              checked={draft.allowPrivateDestination}
              onChange={(e) => set({ allowPrivateDestination: e.target.checked })}
            />
          )}

          <Checkbox
            label={t('apis.advanced.signIn')}
            help={t('apis.advanced.signInHelp')}
            checked={draft.connectable}
            onChange={(e) => set({ connectable: e.target.checked })}
          />
          {draft.connectable && (
            <>
              <RedirectAddress />
              <Field label={t('apis.field.authorizationUrl')}>
                <Input
                  code
                  type="url"
                  value={draft.connectionAuthorizationUrl}
                  onChange={(e) => set({ connectionAuthorizationUrl: e.target.value })}
                  autoComplete="off"
                  placeholder="https://accounts.example.com/authorize"
                />
              </Field>
              <Field label={t('apis.field.signInTokenUrl')}>
                <Input
                  code
                  type="url"
                  value={draft.connectionTokenUrl}
                  onChange={(e) => set({ connectionTokenUrl: e.target.value })}
                  autoComplete="off"
                  placeholder="https://accounts.example.com/api/token"
                />
              </Field>
              <Field label={t('apis.field.signInScopes')} optional>
                <Input code value={draft.connectionScopes} onChange={(e) => set({ connectionScopes: e.target.value })} autoComplete="off" />
              </Field>
              <ClientAuth value={draft.connectionClientAuth} onChange={(connectionClientAuth) => set({ connectionClientAuth })} />
            </>
          )}

          <Checkbox label={t('apis.advanced.cache')} checked={draft.cacheEnabled} onChange={(e) => set({ cacheEnabled: e.target.checked })} />
          {draft.cacheEnabled && (
            <Field label={t('apis.field.cacheTtl')} help={t('apis.field.cacheTtlHelp')}>
              <Input type="number" min={0} max={86400} value={draft.cacheTtlSeconds} onChange={(e) => set({ cacheTtlSeconds: number(e.target.value) })} />
            </Field>
          )}

          <Checkbox
            label={t('apis.advanced.normalize')}
            help={t('apis.advanced.normalizeHelp')}
            checked={draft.normalizeJson}
            onChange={(e) => set({ normalizeJson: e.target.checked })}
          />
          {draft.normalizeJson && (
            <Field label={t('apis.field.arrayPaths')} optional help={t('apis.field.arrayPathsHelp')}>
              <Input
                code
                value={draft.jsonArrayPaths}
                onChange={(e) => set({ jsonArrayPaths: e.target.value })}
                autoComplete="off"
                maxLength={1000}
                placeholder="MediaContainer.Directory, Location"
              />
            </Field>
          )}

          <Checkbox label={t('apis.advanced.graphql')} checked={draft.graphql} onChange={(e) => set({ graphql: e.target.checked })} />
          {draft.graphql && (
            <>
              <Field label={t('apis.field.graphqlPath')}>
                <Input code value={draft.graphqlPath} onChange={(e) => set({ graphqlPath: e.target.value })} autoComplete="off" maxLength={200} placeholder="/graphql" />
              </Field>
              <div className="grid grid-cols-2 gap-3">
                <Field label={t('apis.field.graphqlDepth')} help={t('apis.field.zeroNoLimit')}>
                  <Input type="number" min={0} max={100} value={draft.graphqlMaxDepth} onChange={(e) => set({ graphqlMaxDepth: number(e.target.value) })} />
                </Field>
                <Field label={t('apis.field.graphqlAliases')} help={t('apis.field.zeroNoLimit')}>
                  <Input type="number" min={0} max={10000} value={draft.graphqlMaxAliases} onChange={(e) => set({ graphqlMaxAliases: number(e.target.value) })} />
                </Field>
              </div>
            </>
          )}

          <div className="grid grid-cols-2 gap-3">
            <Field label={t('apis.field.rateLimit')} help={t('apis.field.zeroNoLimit')}>
              <Input type="number" min={0} max={1000000} value={draft.rateLimitPerMinute} onChange={(e) => set({ rateLimitPerMinute: number(e.target.value) })} />
            </Field>
            <Field label={t('apis.field.burst')} help={t('apis.field.burstHelp')}>
              <Input type="number" min={0} max={100000} value={draft.rateLimitBurst} onChange={(e) => set({ rateLimitBurst: number(e.target.value) })} />
            </Field>
          </div>
        </div>
      </Disclosure>
    </>
  );
}

function ClientAuth({ value, onChange }: { value: TokenClientAuth; onChange: (value: TokenClientAuth) => void }) {
  const { t } = useI18n();
  return (
    <Field label={t('apis.field.clientAuth')}>
      <Select
        value={value}
        onChange={(e) => onChange(e.target.value as TokenClientAuth)}
        options={[
          { value: 'BASIC', label: t('apis.field.clientAuthBasic') },
          { value: 'POST', label: t('apis.field.clientAuthPost') },
        ]}
      />
    </Field>
  );
}

/** The recipe for a signed request. Setting a header clears the parameter: each goes in one place. */
function SigningFields({ value, onChange }: { value: Signing; onChange: (next: Signing) => void }) {
  const { t } = useI18n();
  const set = (patch: Partial<Signing>) => onChange({ ...value, ...patch });
  return (
    <>
      <Field label={t('apis.field.signTemplate')} help={t('apis.field.signTemplateHelp')}>
        <Input code value={value.template} onChange={(e) => set({ template: e.target.value })} autoComplete="off" placeholder="{timestamp}{method}{path}{body}" />
      </Field>
      <div className="grid grid-cols-2 gap-3">
        <Field label={t('apis.field.signAlgorithm')}>
          <Select
            value={value.algorithm}
            onChange={(e) => set({ algorithm: e.target.value as SignatureAlgorithm })}
            options={[
              { value: 'HMAC_SHA256', label: 'HMAC-SHA256' },
              { value: 'HMAC_SHA512', label: 'HMAC-SHA512' },
            ]}
          />
        </Field>
        <Field label={t('apis.field.signEncoding')}>
          <Select
            value={value.encoding}
            onChange={(e) => set({ encoding: e.target.value as SignatureEncoding })}
            options={[
              { value: 'HEX', label: t('apis.field.signHex') },
              { value: 'BASE64', label: 'Base64' },
            ]}
          />
        </Field>
        <Field label={t('apis.field.signHeader')} help={t('apis.field.signPlaceHelp')}>
          <Input
            code
            value={value.signatureHeader}
            onChange={(e) => set({ signatureHeader: e.target.value, signatureParameter: '' })}
            autoComplete="off"
            placeholder="CB-ACCESS-SIGN"
          />
        </Field>
        <Field label={t('apis.field.signParameter')}>
          <Input
            code
            value={value.signatureParameter}
            onChange={(e) => set({ signatureParameter: e.target.value, signatureHeader: '' })}
            autoComplete="off"
            placeholder="signature"
          />
        </Field>
        <Field label={t('apis.field.timestampHeader')} optional>
          <Input
            code
            value={value.timestampHeader}
            onChange={(e) => set({ timestampHeader: e.target.value, timestampParameter: '' })}
            autoComplete="off"
            placeholder="CB-ACCESS-TIMESTAMP"
          />
        </Field>
        <Field label={t('apis.field.timestampParameter')} optional>
          <Input
            code
            value={value.timestampParameter}
            onChange={(e) => set({ timestampParameter: e.target.value, timestampHeader: '' })}
            autoComplete="off"
            placeholder="timestamp"
          />
        </Field>
      </div>
    </>
  );
}

/**
 * The address to declare at the other company before anybody can sign in there. Asked of the server:
 * it is built from this deployment's public URL, and when that was never set the address is a local
 * default every company refuses, which is said here rather than discovered after a refusal.
 */
export function RedirectAddress() {
  const { t } = useI18n();
  const callback = useOAuthCallback();
  if (!callback.data) return null;
  return (
    <>
      <Labelled label={t('apis.signIn.redirect')}>
        <CopyField value={callback.data.url} copyLabel={t('apis.signIn.copyRedirect')} />
      </Labelled>
      {!callback.data.configured && (
        <Note tone="warning" role="note">
          {t('apis.signIn.redirectUnset')}
        </Note>
      )}
    </>
  );
}

/** "Add an API": the destination, then its secret, in one panel and one save. */
export function NewApiDrawer({ open, onClose, onCreated }: { open: boolean; onClose: () => void; onCreated: (api: Provider) => void }) {
  if (!open) return null;
  return <NewApi onClose={onClose} onCreated={onCreated} />;
}

function NewApi({ onClose, onCreated }: { onClose: () => void; onCreated: (api: Provider) => void }) {
  const { t } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();
  const client = useQueryClient();
  const createCredential = useCreateCredential();
  const formId = useId();

  const [draft, setDraft] = useState<ApiDraft>(NEW_API);
  const [slugEdited, setSlugEdited] = useState(false);
  const [expiresAt, setExpiresAt] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const secret = useSecretInput();
  const signInClient = useSecretInput();

  // The address follows the name until somebody edits it.
  const effective: ApiDraft = slugEdited ? draft : { ...draft, slug: toSlug(draft.name) };
  const set: SetDraft = (patch) => {
    if (patch.slug !== undefined) setSlugEdited(true);
    setDraft((current) => ({ ...current, ...patch }));
  };
  const open = effective.authType === 'NONE';
  const needsClient = signInNeedsClient({ authType: effective.authType, connectionAuthorizationUrl: effective.connectable ? 'yes' : null });

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const problem = problemOf(effective);
    if (problem) {
      setError(t(problem));
      return;
    }
    setBusy(true);
    setError('');
    let created: Provider | null = null;
    try {
      created = await post<Provider>('/providers', toApiInput(effective));
      // An open API gets its record at once, since there is nothing to type for it. Any other gets
      // one when a secret was typed; without it the API waits in the list as "Secret missing".
      if (open || secret.filled) {
        const input = credentialInputFor(created, open ? null : secret.read(), open ? null : fromDateInput(expiresAt));
        await createCredential.mutateAsync(needsClient && signInClient.filled ? { ...input, connectionSecret: signInClient.read() } : input);
      }
      secret.clear();
      signInClient.clear();
      await Promise.all([keys.providers, keys.credentials, ['audit']].map((queryKey) => client.invalidateQueries({ queryKey })));
      toast.success(t('apis.new.created'));
      onCreated(created);
    } catch (x) {
      // A destination whose secret was refused is taken back, so a failed attempt leaves nothing behind.
      if (created) await del(`/providers/${created.id}`).catch(() => undefined);
      setError(describe(x));
      setBusy(false);
    }
  }

  return (
    <Drawer
      open
      onClose={onClose}
      title={t('apis.new.title')}
      sealed={busy}
      footer={
        <>
          <Button onClick={onClose} disabled={busy}>
            {t('common.action.cancel')}
          </Button>
          <Button variant="primary" type="submit" form={formId} loading={busy}>
            {t('apis.new.submit')}
          </Button>
        </>
      }
    >
      <form id={formId} noValidate onSubmit={(event) => void submit(event)} className="flex flex-col gap-4">
        <ApiFields draft={effective} set={set} editing={false}>
          {!open && (
            <>
              <SecretField
                label={t(secretLabel(effective.authType))}
                optional
                help={t('apis.new.secretHelp')}
                placeholder={secretPlaceholder(effective.authType)}
                {...secret.field}
              />
              {secret.filled && (
                <Field label={t('apis.secret.expires')} optional help={t('apis.secret.expiresHelp', { days: NOTICE_DAYS })}>
                  <Input type="date" value={expiresAt} onChange={(e) => setExpiresAt(e.target.value)} />
                </Field>
              )}
              {needsClient && secret.filled && (
                <SecretField label={t('apis.secret.signInClient')} optional placeholder="client_id:client_secret" {...signInClient.field} />
              )}
            </>
          )}
        </ApiFields>
        {error && <Note tone="danger">{error}</Note>}
      </form>
    </Drawer>
  );
}

/** The Destination editor: every setting of an API, for an administrator. */
export function EditApiDrawer({ api, onClose }: { api: Provider | null; onClose: () => void }) {
  if (!api) return null;
  return <EditApi api={api} onClose={onClose} />;
}

function EditApi({ api, onClose }: { api: Provider; onClose: () => void }) {
  const { t } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();
  const update = useUpdateProvider();
  const formId = useId();
  const [draft, setDraft] = useState(() => draftFrom(api));
  const [error, setError] = useState('');
  const set: SetDraft = (patch) => setDraft((current) => ({ ...current, ...patch }));

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const problem = problemOf(draft);
    if (problem) {
      setError(t(problem));
      return;
    }
    setError('');
    try {
      await update.mutateAsync({ id: api.id, input: toApiInput(draft) });
      toast.success(t('common.state.saved'));
      onClose();
    } catch (x) {
      setError(describe(x));
    }
  }

  return (
    <Drawer
      open
      onClose={onClose}
      title={t('apis.destination.editTitle')}
      sealed={update.isPending}
      footer={
        <>
          <Button onClick={onClose} disabled={update.isPending}>
            {t('common.action.cancel')}
          </Button>
          <Button variant="primary" type="submit" form={formId} loading={update.isPending}>
            {t('common.action.save')}
          </Button>
        </>
      }
    >
      <form id={formId} noValidate onSubmit={(event) => void submit(event)} className="flex flex-col gap-4">
        <ApiFields draft={draft} set={set} editing />
        {error && <Note tone="danger">{error}</Note>}
      </form>
    </Drawer>
  );
}
