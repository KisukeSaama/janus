import { useState, type FormEvent, type ReactNode } from 'react';
import { KeyRound } from 'lucide-react';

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
import { leaveFor, navigate, paths } from '../../app/routes';
import { StandaloneLayout, StandaloneTitle } from '../../app/StandaloneLayout';
import { Button, DefinitionList, Note, SecretField, type DefinitionItem } from '../../components';
import { useSecretInput } from '../../hooks/useSecretInput';
import { useI18n, type MessageKey } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';
import { daysRemaining } from '../../lib/expiry';

import { DeadEnd, Loading } from './parts';

/**
 * The page an assistant's link leads to when it needs a secret it must never see.
 *
 * The link is not a key to anything. It names a record, opening it takes a console session, and the
 * server answers only to the record's owner, so a link forwarded to somebody else opens nothing.
 *
 * What is typed here goes to the same endpoint, the same validation and the same vault as a secret
 * typed anywhere else in the console. The field never shows it back, offers nothing to autofill, and
 * is emptied the moment Janus accepts it; the assistant only ever learns that the secret is there.
 */
export function ProvidePage({ identity, credentialId }: { identity: Identity; credentialId: string }) {
  return (
    <StandaloneLayout identity={identity}>
      <Request id={credentialId} />
    </StandaloneLayout>
  );
}

/** The record's state, from a server that may predate requests and only report the old flag. */
function statusOf(credential: Credential): CredentialStatus {
  return credential.status ?? (credential.awaitingAuthorization ? 'awaiting_connection' : 'ready');
}

function Request({ id }: { id: string }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const credential = useCredential(id);
  /** Set by this page's own answer, so "already provided" is never what greets the person who provided it. */
  const [provided, setProvided] = useState(false);

  if (credential.isPending) return <Loading label={t('standalone.provide.loading')} />;

  if (credential.isError) {
    // Unknown, swept and somebody else's are one answer from the server, and one to the reader.
    if (credential.error instanceof ApiError && credential.error.status === 404) {
      return (
        <DeadEnd
          title={t('standalone.provide.notFoundTitle')}
          body={t('standalone.provide.notFoundBody')}
          next={t('standalone.provide.askAgain')}
        />
      );
    }
    return (
      <>
        <StandaloneTitle>{t('standalone.provide.failedTitle')}</StandaloneTitle>
        <Note tone="danger">{describe(credential.error)}</Note>
        <Button block onClick={() => void credential.refetch()}>
          {t('standalone.provide.retry')}
        </Button>
      </>
    );
  }

  const record = credential.data;
  if (provided) return <Provided credential={record} />;

  switch (statusOf(record)) {
    case 'expired':
      return (
        <DeadEnd
          title={t('standalone.provide.expiredTitle')}
          body={t('standalone.provide.expiredBody')}
          next={t('standalone.provide.askAgain')}
        />
      );
    case 'ready':
      return <DeadEnd title={t('standalone.provide.readyTitle', { api: record.providerName })} body={t('standalone.provide.readyBody')} />;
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

/** Who is asking, for what, and until when, above whichever answer the record needs. */
function Asked({ credential, children }: { credential: Credential; children: ReactNode }) {
  const { t, tc, tEnum, formatDateTime } = useI18n();
  const connection = statusOf(credential) === 'awaiting_connection';
  const expires = credential.requestExpiresAt;
  const days = expires ? daysRemaining(expires) : null;

  const facts: DefinitionItem[] = [
    {
      term: t('standalone.provide.api'),
      value: (
        <>
          <span className="t-strong">{credential.providerName}</span>{' '}
          <span className="t-meta">{tEnum('common.authType', credential.authType)}</span>
        </>
      ),
    },
  ];
  // Only a request has a requester. An account sign-in the console itself is waiting on arrives
  // here too, and saying an assistant asked for it would be untrue.
  if (credential.requestedAt) {
    facts.push({
      term: t('standalone.provide.requestedBy'),
      value: (
        <>
          {/* The client's own name for itself, quoted as it is on the consent screen. */}
          {credential.requestedBy ? `“${credential.requestedBy}”` : <span className="t-muted">{t('standalone.provide.requestedByUnknown')}</span>}{' '}
          <span className="t-meta">{formatDateTime(credential.requestedAt)}</span>
        </>
      ),
    });
  }
  if (expires && days !== null) {
    facts.push({
      term: t('standalone.provide.expires'),
      value: (
        <>
          {formatDateTime(expires)} <span className="t-meta">{days <= 0 ? t('common.time.today') : tc('common.time.inDays', days)}</span>
        </>
      ),
    });
  }

  return (
    <>
      <StandaloneTitle>
        {connection
          ? t('standalone.provide.titleConnection', { api: credential.providerName })
          : t('standalone.provide.titleSecret', { api: credential.providerName })}
      </StandaloneTitle>
      <p className="t-muted">{connection ? t('standalone.provide.introConnection') : t('standalone.provide.introSecret')}</p>
      <DefinitionList items={facts} />
      {children}
    </>
  );
}

/** What each kind of secret looks like, said where it is typed rather than in the documentation. */
const SECRET_LABEL: Partial<Record<AuthType, MessageKey>> = {
  BASIC: 'standalone.provide.secretLabelBasic',
  OAUTH2_CLIENT_CREDENTIALS: 'standalone.provide.secretLabelClient',
};

const SECRET_HINT: Partial<Record<AuthType, MessageKey>> = {
  BEARER: 'standalone.provide.hintBearer',
  API_KEY_HEADER: 'standalone.provide.hintApiKeyHeader',
  API_KEY_QUERY: 'standalone.provide.hintApiKeyQuery',
  BASIC: 'standalone.provide.hintBasic',
  OAUTH2_CLIENT_CREDENTIALS: 'standalone.provide.hintOauth2',
};

const SECRET_SHAPE: Partial<Record<AuthType, string>> = {
  BASIC: 'username:password',
  OAUTH2_CLIENT_CREDENTIALS: 'client_id:client_secret',
};

/**
 * The value, typed once.
 *
 * Deliberately not a controlled input (`SecretField`, `useSecretInput`): it never reaches the
 * markup, is read once on submit, and is emptied the moment Janus accepts it. Nothing on this page
 * renders it: no echo, no toggle to reveal it, no success line that quotes it.
 *
 * An API that also offers an account sign-in, and whose own secret is not an OAuth client, needs a
 * second value: the client that sign-in uses. The server says so itself (`connectionAwaitingSecret`),
 * so the page asks for it exactly then. It is optional here: the secret works without it.
 */
function SecretEntry({ credential, onProvided }: { credential: Credential; onProvided: () => void }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const provide = useProvideSecret();
  const secret = useSecretInput();
  const connectionSecret = useSecretInput();
  const [error, setError] = useState('');
  const needsConnection = credential.connectionAwaitingSecret === true;

  function clear() {
    secret.clear();
    connectionSecret.clear();
  }

  async function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const value = secret.read();
    if (!value) return;
    setError('');
    try {
      await provide.mutateAsync({
        id: credential.id,
        secret: value,
        connectionSecret: needsConnection ? connectionSecret.read() || undefined : undefined,
      });
      clear();
      onProvided();
    } catch (x) {
      if (x instanceof ApiError && x.status === 409) {
        // Answered meanwhile, from another tab, or lapsed. The values go nowhere, and the refetch
        // the mutation triggers redraws the page as whatever the record now is.
        clear();
        return;
      }
      // A refused value stays in the field to be corrected; it has gone nowhere but this page.
      setError(describe(x));
    }
  }

  const hint = SECRET_HINT[credential.authType];

  return (
    <form className="stack" onSubmit={(e) => void submit(e)} autoComplete="off">
      <SecretField
        label={t(SECRET_LABEL[credential.authType] ?? 'standalone.provide.secretLabel')}
        name="secret"
        required
        placeholder={SECRET_SHAPE[credential.authType]}
        disabled={provide.isPending}
        {...secret.field}
        help={`${hint ? `${t(hint)} ` : ''}${t('standalone.provide.secretHint')}`}
      />

      {needsConnection && (
        <SecretField
          label={t('standalone.provide.connectionSecretLabel')}
          name="connectionSecret"
          placeholder="client_id:client_secret"
          disabled={provide.isPending}
          {...connectionSecret.field}
          help={t('standalone.provide.connectionSecretHint', { api: credential.providerName })}
        />
      )}

      {error && <Note tone="danger">{error}</Note>}

      <Button type="submit" variant="primary" block icon={KeyRound} loading={provide.isPending} disabled={!secret.filled}>
        {t('standalone.provide.submit')}
      </Button>
    </form>
  );
}

/**
 * An account sign-in: the ordinary consent flow, started from here. The browser goes to the other
 * site whole, because several refuse to be framed and a blocked popup fails silently.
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
      <p className="t-muted">{t('standalone.provide.connectLead', { api: credential.providerName })}</p>
      {error && <Note tone="danger">{error}</Note>}
      <Button variant="primary" block loading={start.isPending || leaving} onClick={() => void connect()}>
        {t('standalone.provide.connect', { api: credential.providerName })}
      </Button>
    </>
  );
}

/** The end of the request: what is true now, and that nothing is left to do here. */
function Provided({ credential }: { credential: Credential }) {
  const { t } = useI18n();
  return (
    <>
      <StandaloneTitle>{t('standalone.provide.doneTitle', { api: credential.providerName })}</StandaloneTitle>
      <Note tone="success" role="status">
        {t('standalone.provide.doneBody')}
      </Note>
      <Button block onClick={() => navigate(paths.api(credential.providerId), { replace: true })}>
        {t('standalone.provide.openApis')}
      </Button>
    </>
  );
}
