import { useState } from 'react';
import { AlertTriangle, Laptop } from 'lucide-react';

import {
  ApiError,
  useDecideMcpAuthorization,
  useMcpAuthorization,
  type Identity,
  type McpAuthorization,
  type McpCapability,
} from '../api';
import { CheckField } from '../components';
import { useI18n, type MessageKey } from '../i18n';
import { useErrorMessage } from '../lib/errors';

import { leaveFor } from './routes';
import { Alert, DeadEnd, Frame, Item, Loading, Title } from './Standalone';

/**
 * An AI assistant asking to act as the person signed in.
 *
 * An MCP client sends the browser to Janus, and Janus sends it here with the id of the request it is
 * holding. What is decided is not a setting but a delegation: whatever the assistant does afterwards,
 * the journal will write down under this person's name. So the screen says three things before it
 * offers a button — who is asking, where the answer goes, and what that answer lets them do — and it
 * says them in that order because it is the order in which they can be trusted least.
 *
 * The name is the client's own claim about itself; anybody can register as "Claude". The address the
 * code is returned to is the one fact Janus can vouch for, so it is the largest thing on the screen,
 * and when it is not this computer the screen says so in the warning tone rather than in a footnote.
 *
 * It stands alone, like the sign-in screen, rather than inside the console: a rail offering seven
 * other places to go has no business beside a decision somebody arrived at from another program.
 */

/** What an unusable request is called by the authorization endpoint, and the sentence each one earns. */
const REFUSAL: Record<string, MessageKey> = {
  invalid_client: 'consent.error.invalid_client',
  invalid_redirect_uri: 'consent.error.invalid_redirect_uri',
  invalid_request: 'consent.error.invalid_request',
};

/**
 * What each optional capability is called on this screen, and the sentence that says what ticking it
 * allows and where that stops. Typed against the capability names, so a new one cannot be offered
 * without somebody writing down what it means.
 */
const CAPABILITY: Record<McpCapability, { label: MessageKey; hint: MessageKey }> = {
  enroll: { label: 'consent.capability.enroll', hint: 'consent.capability.enrollHint' },
};

/**
 * Schemes a browser would run or read rather than leave for. The server writes the address and has
 * already checked it against the client's registration; this is the last line, not the first, and it
 * leaves custom schemes alone because a native client may legitimately be reached through one.
 */
const UNSAFE_SCHEME = /^\s*(javascript|data|vbscript|blob|file):/i;

export function ConsentPage({ identity }: { identity: Identity }) {
  const { t } = useI18n();
  const params = new URLSearchParams(window.location.search);
  const request = params.get('request') ?? '';
  const refused = params.get('error') ?? (request ? null : 'invalid_request');

  return (
    <Frame identity={identity} tagline={t('consent.tagline')}>
      {refused ? <Unusable reason={refused} /> : <Request id={request} identity={identity} />}
    </Frame>
  );
}

function Unusable({ reason }: { reason: string }) {
  const { t } = useI18n();
  return (
    <DeadEnd
      title={t('consent.unusableTitle')}
      body={t(REFUSAL[reason] ?? REFUSAL.invalid_request)}
      next={t('consent.startAgain')}
    />
  );
}

function Request({ id, identity }: { id: string; identity: Identity }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const authorization = useMcpAuthorization(id);

  if (authorization.isPending) {
    return <Loading label={t('consent.loading')} />;
  }

  if (authorization.isError) {
    // Unknown, expired and already answered are one answer from the server, and one to the reader:
    // whichever it was, this request can no longer be decided and a new one has to be started.
    if (authorization.error instanceof ApiError && authorization.error.status === 404) {
      return <DeadEnd title={t('consent.expiredTitle')} body={t('consent.expiredBody')} next={t('consent.startAgain')} />;
    }
    return (
      <>
        <Title>{t('consent.failedTitle')}</Title>
        <Alert>{describe(authorization.error)}</Alert>
        <button type="button" className="btn btn-secondary mt-6 w-full" onClick={() => void authorization.refetch()}>
          {t('consent.retry')}
        </button>
      </>
    );
  }

  return <Decision id={id} identity={identity} request={authorization.data} />;
}

function Decision({ id, identity, request }: { id: string; identity: Identity; request: McpAuthorization }) {
  const { t, formatTime } = useI18n();
  const describe = useErrorMessage();
  const decide = useDecideMcpAuthorization();
  const [error, setError] = useState('');
  /**
   * Which answer is on its way. Held after it is accepted as well as while it is sent: from then on
   * the page is leaving, and a second answer to a request already decided would only be a 404.
   */
  const [answering, setAnswering] = useState<'approve' | 'deny' | null>(null);
  const [leaving, setLeaving] = useState(false);

  const administrator = identity.role !== 'USER';
  const busy = answering !== null;

  /**
   * The powers on offer beyond the delegation itself, and the ones ticked. Only those this screen
   * can explain are drawn: a capability granted from a box whose consequence nobody read is not
   * consent, so an unknown name from a newer server is simply never offered.
   */
  // Own keys only: `in` would also find `constructor` and the rest of the prototype, and a name the
  // screen cannot explain must never reach the approval.
  const offered = (request.capabilities ?? [])
    .map((c) => c?.name)
    .filter((name): name is McpCapability => typeof name === 'string' && Object.hasOwn(CAPABILITY, name));
  const [granted, setGranted] = useState<McpCapability[]>([]);

  async function answer(approve: boolean) {
    setError('');
    setAnswering(approve ? 'approve' : 'deny');
    try {
      const { redirectUrl } = await decide.mutateAsync({
        request: id,
        approve,
        capabilities: approve ? granted.filter((name) => offered.includes(name)) : [],
      });
      if (UNSAFE_SCHEME.test(redirectUrl)) {
        setError(t('consent.badRedirect'));
        return;
      }
      setLeaving(true);
      leaveFor(redirectUrl);
    } catch (x) {
      setError(describe(x));
      setAnswering(null);
    }
  }

  const label = (which: 'approve' | 'deny') =>
    answering !== which ? t(`consent.${which}`) : leaving ? t('consent.returning') : t('common.working');

  return (
    <>
      <p className="stamp mb-2 text-accent-text">{t('consent.stamp')}</p>
      <Title>{t('consent.title')}</Title>
      <p className="mt-1.5 text-sm text-text-2">{t('consent.intro')}</p>

      <dl className="mt-6 space-y-4">
        {/* The claim: set as a quotation, and labelled as one. */}
        <div>
          <dt className="stamp mb-1.5 text-text-2">{t('consent.clientLabel')}</dt>
          <dd>
            <p className="break-words text-base font-medium">“{request.clientName}”</p>
            <p className="mt-1 text-xs text-text-2">{t('consent.clientHint')}</p>
          </dd>
        </div>

        {/* The fact: where the code goes. The host is what a person can recognise; the rest is proof. */}
        <div>
          <dt className="stamp mb-1.5 text-text-2">{t('consent.redirectLabel')}</dt>
          <dd>
            <p className="data break-all text-lg font-semibold">{request.redirectHost}</p>
            <p className="data mt-1 break-all text-xs text-text-2">{request.redirectUri}</p>
          </dd>
        </div>
      </dl>

      {request.loopback ? (
        <p className="mt-4 flex items-start gap-2.5 rounded-panel border border-line bg-sunk px-3.5 py-3 text-sm">
          <Laptop size={16} strokeWidth={2} className="mt-0.5 shrink-0 text-text-2" aria-hidden="true" />
          <span>{t('consent.loopback')}</span>
        </p>
      ) : (
        <div
          role="note"
          className="mt-4 flex items-start gap-2.5 rounded-panel border border-warn/45 bg-warn-wash px-3.5 py-3 text-sm"
        >
          <AlertTriangle size={16} strokeWidth={2} className="mt-0.5 shrink-0 text-warn" aria-hidden="true" />
          <span>
            <strong className="font-semibold">{t('consent.remoteTitle')}</strong>{' '}
            {t('consent.remote', { host: request.redirectHost })}
          </span>
        </div>
      )}

      <section className="mt-6 border-t border-line pt-5" aria-labelledby="consent-can">
        <h2 id="consent-can" className="text-base font-semibold">
          {t('consent.canTitle')}
        </h2>
        <p className="mt-1 text-sm text-text-2">
          {t('consent.canLead', {
            name: identity.displayName,
            role: t(`roles.${identity.role}` as MessageKey),
          })}
        </p>
        <ul className="mt-3 space-y-2">
          <Item>{administrator ? t('consent.can.apisAdmin') : t('consent.can.apisUser')}</Item>
          <Item>{t('consent.can.services')}</Item>
          <Item>{t('consent.can.credentials')}</Item>
          <Item>{t('consent.can.requests')}</Item>
          <Item>{t('consent.can.file')}</Item>
        </ul>
      </section>

      <section className="mt-5" aria-labelledby="consent-never">
        <h2 id="consent-never" className="text-base font-semibold">
          {t('consent.neverTitle')}
        </h2>
        <ul className="mt-3 space-y-2">
          <Item>{t('consent.never.secrets')}</Item>
          <Item>{t('consent.never.keys')}</Item>
        </ul>
      </section>

      {offered.length > 0 && (
        <section className="mt-5 border-t border-line pt-5" aria-labelledby="consent-optional">
          <h2 id="consent-optional" className="text-base font-semibold">
            {t('consent.optionalTitle')}
          </h2>
          <p className="mt-1 text-sm text-text-2">{t('consent.optionalLead')}</p>
          <div className="mt-3 space-y-3">
            {offered.map((name) => (
              <CheckField
                key={name}
                name={`capability-${name}`}
                label={t(CAPABILITY[name].label)}
                hint={t(CAPABILITY[name].hint)}
                checked={granted.includes(name)}
                disabled={busy}
                onChange={(e) =>
                  setGranted((current) =>
                    e.target.checked ? [...current, name] : current.filter((held) => held !== name),
                  )
                }
              />
            ))}
          </div>
        </section>
      )}

      <p className="mt-5 text-xs text-text-2">
        {t('consent.revoke')} {t('consent.expires', { time: formatTime(request.expiresAt) })}
      </p>

      {error && <Alert>{error}</Alert>}

      {/*
       * Neither button takes the focus on arrival: a delegation should not be one stray Enter away.
       * Approve is last in reading order and on the right, where a primary action sits everywhere
       * else in the console; on a phone it is on top, nearest the thumb, with the refusal under it.
       */}
      <div className="mt-6 flex flex-col-reverse gap-2 border-t border-line pt-5 sm:flex-row sm:justify-end">
        <button type="button" className="btn btn-secondary" disabled={busy} onClick={() => void answer(false)}>
          {label('deny')}
        </button>
        <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void answer(true)}>
          {label('approve')}
        </button>
      </div>
      <p className="sr-only" aria-live="polite">
        {leaving ? t('consent.returning') : ''}
      </p>
    </>
  );
}
