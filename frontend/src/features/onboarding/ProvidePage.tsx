import { useId, useRef, useState, type FormEvent } from 'react';
import { CheckCircle2, KeyRound } from 'lucide-react';

import {
  ApiError,
  useCredential,
  useProvideSecret,
  useStartAuthorization,
  type AuthType,
  type Credential,
  type CredentialStatus,
  type Identity,
} from '../../api';
import { leaveFor, useLocation } from '../../app/routes';
import { Alert, DeadEnd, Frame, Loading, Title } from '../../app/Standalone';
import { useI18n, type MessageKey } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';
import { daysRemaining } from '../../lib/expiry';

/**
 * The page an assistant's link leads to when it needs a secret it must never see.
 *
 * An assistant over MCP can create a credential but not fill it: it asks for one, Janus records the
 * request, and the assistant hands the person this address. The link is not a key to anything. It
 * names a credential, opening it takes a console session, and the server answers only to the
 * credential's owner — the same account the assistant acts as — so a link forwarded to somebody else,
 * or pasted into the wrong chat, opens nothing for them.
 *
 * What is typed here goes to the same endpoint, the same validation and the same vault as a secret
 * typed anywhere else in the console. The field never shows it back, offers nothing to autofill, and
 * is emptied the moment Janus accepts it; the assistant only ever learns that the credential is ready.
 */
export function ProvidePage({ identity, credentialId }: { identity: Identity; credentialId: string }) {
  const { t } = useI18n();
  return (
    <Frame identity={identity} tagline={t('provide.tagline')}>
      <Request id={credentialId} />
    </Frame>
  );
}

/** What a credential's state is, from a server that may predate requests and only report the old flag. */
function statusOf(credential: Credential): CredentialStatus {
  return credential.status ?? (credential.awaitingAuthorization ? 'awaiting_connection' : 'ready');
}

function Request({ id }: { id: string }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const credential = useCredential(id);
  /** Set by this page's own answer, so "already provided" is never what greets the person who provided it. */
  const [provided, setProvided] = useState(false);

  if (credential.isPending) return <Loading label={t('provide.loading')} />;

  if (credential.isError) {
    // Unknown, swept and somebody else's are one answer from the server, and one to the reader.
    if (credential.error instanceof ApiError && credential.error.status === 404) {
      return <DeadEnd title={t('provide.notFoundTitle')} body={t('provide.notFoundBody')} next={t('provide.askAgain')} />;
    }
    return (
      <>
        <Title>{t('provide.failedTitle')}</Title>
        <Alert>{describe(credential.error)}</Alert>
        <button type="button" className="btn btn-secondary mt-6 w-full" onClick={() => void credential.refetch()}>
          {t('provide.retry')}
        </button>
      </>
    );
  }

  const record = credential.data;
  if (provided) return <Provided credential={record} />;

  switch (statusOf(record)) {
    case 'expired':
      return <DeadEnd title={t('provide.expiredTitle')} body={t('provide.expiredBody')} next={t('provide.askAgain')} />;
    case 'ready':
      return (
        <DeadEnd
          title={t('provide.readyTitle', { api: record.providerName })}
          body={t('provide.readyBody')}
        />
      );
    case 'awaiting_connection':
      return (
        <Asked credential={record}>
          <Connect credential={record} />
        </Asked>
      );
    case 'awaiting_secret':
      return (
        <Asked credential={record}>
          <SecretEntry credential={record} onProvided={() => setProvided(true)} />
        </Asked>
      );
  }
}

/** Who is asking, for what, and until when, above whichever answer the credential needs. */
function Asked({ credential, children }: { credential: Credential; children: React.ReactNode }) {
  const { t, tc, tEnum, formatTimestamp } = useI18n();
  const connection = statusOf(credential) === 'awaiting_connection';
  const expires = credential.requestExpiresAt;
  const days = expires ? daysRemaining(expires) : null;

  return (
    <>
      <p className="stamp mb-2 text-accent-text">{connection ? t('provide.stampConnection') : t('provide.stampSecret')}</p>
      <Title>
        {connection
          ? t('provide.titleConnection', { api: credential.providerName })
          : t('provide.titleSecret', { api: credential.providerName })}
      </Title>
      <p className="mt-1.5 text-sm text-text-2">{connection ? t('provide.introConnection') : t('provide.introSecret')}</p>

      <dl className="mt-6 grid grid-cols-[auto_1fr] gap-x-6 gap-y-3 border-y border-line py-4 text-sm">
        <dt className="text-text-2">{t('provide.api')}</dt>
        <dd className="min-w-0">
          <span className="font-medium">{credential.providerName}</span>
          <span className="ml-2 text-xs text-text-2">{tEnum('authType', credential.authType)}</span>
        </dd>

        <dt className="text-text-2">{t('provide.reference')}</dt>
        <dd className="data min-w-0 break-all">{credential.name}</dd>

        {/* Only a request has a requester. An account connection the console itself is waiting on
            arrives here too, and saying an assistant asked for it would be untrue. */}
        {credential.requestedAt && (
          <>
            <dt className="text-text-2">{t('provide.requestedBy')}</dt>
            <dd className="min-w-0 break-words">
              {/* The client's own name for itself, quoted as it is on the consent screen. */}
              {credential.requestedBy ? (
                `“${credential.requestedBy}”`
              ) : (
                <span className="text-text-3">{t('provide.requestedByUnknown')}</span>
              )}
              <span className="data ml-2 text-xs text-text-2">{formatTimestamp(credential.requestedAt)}</span>
            </dd>
          </>
        )}

        {expires && days !== null && (
          <>
            <dt className="text-text-2">{t('provide.expires')}</dt>
            <dd className="min-w-0">
              <span className="data">{formatTimestamp(expires)}</span>
              <span className={`ml-2 text-xs ${days <= 1 ? 'text-warn' : 'text-text-2'}`}>
                {days <= 0 ? t('expiry.today') : tc('expiry.inDays', days)}
              </span>
            </dd>
          </>
        )}
      </dl>

      {children}
    </>
  );
}

/** What each strategy's value looks like, said where it is typed rather than in the documentation. */
const SECRET_LABEL: Partial<Record<AuthType, MessageKey>> = {
  BASIC: 'credentials.fieldSecretBasic',
  OAUTH2_CLIENT_CREDENTIALS: 'credentials.fieldSecretClient',
};

const SECRET_HINT: Partial<Record<AuthType, MessageKey>> = {
  BEARER: 'credentials.hintBearer',
  API_KEY_HEADER: 'credentials.hintApiKeyHeader',
  API_KEY_QUERY: 'credentials.hintApiKeyQuery',
  BASIC: 'credentials.hintBasic',
  OAUTH2_CLIENT_CREDENTIALS: 'credentials.hintOauth2',
};

const SECRET_SHAPE: Partial<Record<AuthType, string>> = {
  BASIC: 'username:password',
  OAUTH2_CLIENT_CREDENTIALS: 'client_id:client_secret',
};

/**
 * The value, typed once.
 *
 * Deliberately not a controlled input. React mirrors a controlled value into the element's `value`
 * attribute, which puts the secret in the markup where anything that serialises the page — an
 * extension, a crash reporter, a saved copy — would find it. Uncontrolled, it lives only in the
 * field's own state, is read once on submit, and the field is emptied the moment Janus accepts it.
 * Nothing on this page — no echo, no toggle to reveal it, no success line that quotes it — renders
 * it. Autofill is refused because the value belongs to another company's API, not to this site, and
 * a password manager offering the console's own sign-in here is an invitation to paste the wrong
 * secret into a vault.
 *
 * An API that also offers an account connection, and whose own credentials are not an OAuth client,
 * needs a second value: the client that connection signs in with. The server says so itself
 * (`connectionAwaitingSecret`), so the page asks for it exactly when it would be refused without it
 * later, rather than re-deriving the rule. It is optional here: the key works without it, and the
 * connection can be given its client from the console afterwards.
 */
function SecretEntry({ credential, onProvided }: { credential: Credential; onProvided: () => void }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const provide = useProvideSecret();
  const fieldId = useId();
  const hintId = useId();
  const connectionId = useId();
  const connectionHintId = useId();
  const field = useRef<HTMLInputElement>(null);
  const connectionField = useRef<HTMLInputElement>(null);
  /** Whether anything is typed, which is all the page needs to know about the value. */
  const [filled, setFilled] = useState(false);
  const [error, setError] = useState('');
  const needsConnection = credential.connectionAwaitingSecret === true;

  function clear() {
    if (field.current) field.current.value = '';
    if (connectionField.current) connectionField.current.value = '';
    setFilled(false);
  }

  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const secret = field.current?.value ?? '';
    if (!secret) return;
    const connectionSecret = needsConnection ? (connectionField.current?.value ?? '') : '';
    setError('');
    try {
      await provide.mutateAsync({ id: credential.id, secret, connectionSecret: connectionSecret || undefined });
      clear();
      onProvided();
    } catch (x) {
      if (x instanceof ApiError && x.status === 409) {
        // Answered meanwhile — from another tab, or lapsed. The values go nowhere, and the refetch
        // the mutation triggers redraws the page as whatever the credential now is.
        clear();
        return;
      }
      // A refused value stays in the field to be corrected; it has gone nowhere but this page.
      setError(describe(x));
    }
  }

  const hint = SECRET_HINT[credential.authType];

  return (
    <form className="mt-5" onSubmit={(e) => void submit(e)} autoComplete="off">
      <label htmlFor={fieldId} className="stamp mb-2 block text-text-2">
        {t(SECRET_LABEL[credential.authType] ?? 'credentials.fieldSecret')}
      </label>
      <input
        ref={field}
        id={fieldId}
        name="secret"
        type="password"
        className="field data"
        required
        autoComplete="off"
        autoCorrect="off"
        autoCapitalize="none"
        spellCheck={false}
        // Password managers that ignore `autocomplete` read these instead.
        data-1p-ignore=""
        data-lpignore="true"
        data-bwignore=""
        placeholder={SECRET_SHAPE[credential.authType]}
        aria-describedby={hintId}
        disabled={provide.isPending}
        onInput={(e) => setFilled(e.currentTarget.value !== '')}
      />
      <p id={hintId} className="mt-1.5 text-xs text-text-2">
        {hint ? `${t(hint)} ` : ''}
        {t('provide.secretHint')}
      </p>

      {needsConnection && (
        <div className="mt-5">
          <label htmlFor={connectionId} className="stamp mb-2 block text-text-2">
            {t('connect.connectionSecret')}
          </label>
          <input
            ref={connectionField}
            id={connectionId}
            name="connectionSecret"
            type="password"
            className="field data"
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="none"
            spellCheck={false}
            data-1p-ignore=""
            data-lpignore="true"
            data-bwignore=""
            placeholder="client_id:client_secret"
            aria-describedby={connectionHintId}
            disabled={provide.isPending}
          />
          <p id={connectionHintId} className="mt-1.5 text-xs text-text-2">
            {t('provide.connectionSecretHint', { api: credential.providerName })}
          </p>
        </div>
      )}

      {error && <Alert>{error}</Alert>}

      <div className="mt-6 border-t border-line pt-5">
        <button type="submit" className="btn btn-primary w-full" disabled={provide.isPending || !filled}>
          <KeyRound size={15} strokeWidth={2.25} />
          {provide.isPending ? t('common.working') : t('provide.submit')}
        </button>
      </div>
    </form>
  );
}

/**
 * An account connection: the console's ordinary consent flow, started from here. The browser goes
 * to the provider whole, because several refuse to be framed and a blocked popup fails silently; the
 * provider sends it back to the console once the person has agreed.
 */
function Connect({ credential }: { credential: Credential }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const start = useStartAuthorization();
  const [error, setError] = useState('');
  const [leaving, setLeaving] = useState(false);

  async function connect() {
    setError('');
    try {
      const { authorizationUrl } = await start.mutateAsync(credential.id);
      setLeaving(true);
      leaveFor(authorizationUrl);
    } catch (x) {
      setError(describe(x));
    }
  }

  return (
    <>
      <p className="mt-5 text-sm text-text-2">{t('provide.connectLead', { api: credential.providerName })}</p>
      {error && <Alert>{error}</Alert>}
      <div className="mt-6 border-t border-line pt-5">
        <button
          type="button"
          className="btn btn-primary w-full"
          disabled={start.isPending || leaving}
          onClick={() => void connect()}
        >
          {start.isPending || leaving ? t('common.working') : t('provide.connect', { api: credential.providerName })}
        </button>
      </div>
    </>
  );
}

/** The end of the request: what is true now, and that nothing is left to do here. */
function Provided({ credential }: { credential: Credential }) {
  const { t } = useI18n();
  const [, navigate] = useLocation();
  return (
    <>
      <p className="stamp mb-2 flex items-center gap-1.5 text-ok">
        <CheckCircle2 size={13} strokeWidth={2.5} aria-hidden="true" />
        {t('provide.doneStamp')}
      </p>
      <Title>{t('provide.doneTitle', { api: credential.providerName })}</Title>
      <p className="mt-2 text-sm text-text-2" role="status">
        {t('provide.doneBody')}
      </p>
      <button
        type="button"
        className="btn btn-secondary mt-6 w-full"
        onClick={() => navigate({ page: 'credentials' }, { replace: true })}
      >
        {t('provide.openApis')}
      </button>
    </>
  );
}
