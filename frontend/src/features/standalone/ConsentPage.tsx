import { useState } from 'react';

import {
  ApiError,
  useDecideMcpAuthorization,
  useMcpAuthorization,
  type Identity,
  type McpAuthorization,
  type McpCapability,
} from '../../api';
import { leaveFor } from '../../app/routes';
import { StandaloneLayout, StandaloneTitle } from '../../app/StandaloneLayout';
import { Button, Checkbox, DefinitionList, Note } from '../../components';
import { useI18n, type MessageKey } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

import { DeadEnd, Group, Loading, Points } from './parts';

/**
 * An AI assistant asking to act as the person signed in.
 *
 * What is decided is a delegation: whatever the assistant does afterwards is written down under this
 * person's name. So the screen says three things before it offers a button: who is asking, where the
 * answer goes, and what that answer lets them do, in the order in which they can be trusted least.
 *
 * The name is the client's own claim about itself. The address the code is returned to is the one
 * fact Janus can vouch for, and when it is not this computer the screen says so in the warning tone.
 */

/** What an unusable request is called by the authorization endpoint, and the sentence each one earns. */
const REFUSAL: Record<string, MessageKey> = {
  invalid_client: 'standalone.consent.error.invalid_client',
  invalid_redirect_uri: 'standalone.consent.error.invalid_redirect_uri',
  invalid_request: 'standalone.consent.error.invalid_request',
};

/**
 * What each optional capability is called on this screen, and the sentence that says what ticking it
 * allows. Typed against the capability names, so a new one cannot be offered without its sentence.
 */
const CAPABILITY: Record<McpCapability, { label: MessageKey; hint: MessageKey }> = {
  enroll: { label: 'standalone.consent.capability.enroll', hint: 'standalone.consent.capability.enrollHint' },
};

/**
 * Schemes a browser would run or read rather than leave for. The server has already checked the
 * address; this is the last line, and it leaves custom schemes alone for native clients.
 */
const UNSAFE_SCHEME = /^\s*(javascript|data|vbscript|blob|file):/i;

export function ConsentPage({ identity }: { identity: Identity }) {
  const { t } = useI18n();
  const params = new URLSearchParams(window.location.search);
  const request = params.get('request') ?? '';
  const refused = params.get('error') ?? (request ? null : 'invalid_request');

  return (
    <StandaloneLayout identity={identity}>
      {refused ? (
        <DeadEnd
          title={t('standalone.consent.unusableTitle')}
          body={t(Object.hasOwn(REFUSAL, refused) ? REFUSAL[refused] : REFUSAL.invalid_request)}
          next={t('standalone.consent.startAgain')}
        />
      ) : (
        <Request id={request} identity={identity} />
      )}
    </StandaloneLayout>
  );
}

function Request({ id, identity }: { id: string; identity: Identity }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const authorization = useMcpAuthorization(id);

  if (authorization.isPending) return <Loading label={t('standalone.consent.loading')} />;

  if (authorization.isError) {
    // Unknown, expired and already answered are one answer from the server, and one to the reader.
    if (authorization.error instanceof ApiError && authorization.error.status === 404) {
      return (
        <DeadEnd
          title={t('standalone.consent.expiredTitle')}
          body={t('standalone.consent.expiredBody')}
          next={t('standalone.consent.startAgain')}
        />
      );
    }
    return (
      <>
        <StandaloneTitle>{t('standalone.consent.failedTitle')}</StandaloneTitle>
        <Note tone="danger">{describe(authorization.error)}</Note>
        <Button block onClick={() => void authorization.refetch()}>
          {t('standalone.consent.retry')}
        </Button>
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
   * can explain are drawn. Own keys only: `in` would also find `constructor` and the rest of the
   * prototype, and a name the screen cannot explain must never reach the approval.
   */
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
        setError(t('standalone.consent.badRedirect'));
        return;
      }
      setLeaving(true);
      leaveFor(redirectUrl);
    } catch (x) {
      setError(describe(x));
      setAnswering(null);
    }
  }

  return (
    <>
      <StandaloneTitle>{t('standalone.consent.title')}</StandaloneTitle>

      <DefinitionList
        items={[
          {
            // The claim: set as a quotation, and labelled as one.
            term: t('standalone.consent.clientLabel'),
            value: (
              <>
                <p className="t-strong">“{request.clientName}”</p>
                <p className="t-meta">{t('standalone.consent.clientHint')}</p>
              </>
            ),
          },
          {
            // The fact: where the code goes. The host is what a person can recognise; the rest is proof.
            term: t('standalone.consent.redirectLabel'),
            value: (
              <>
                <p className="t-strong">{request.redirectHost}</p>
                <p className="t-code t-muted">{request.redirectUri}</p>
              </>
            ),
          },
        ]}
      />

      {request.loopback ? (
        <Note>{t('standalone.consent.loopback')}</Note>
      ) : (
        <Note tone="warning" role="note">
          <strong className="font-semibold">{t('standalone.consent.remoteTitle')}</strong>{' '}
          {t('standalone.consent.remote', { host: request.redirectHost })}
        </Note>
      )}

      <Group title={t('standalone.consent.canTitle')}>
        <p className="t-muted">
          {t('standalone.consent.canLead', { name: identity.displayName, role: t(`common.role.${identity.role}`) })}
        </p>
        <Points>
          <li>{administrator ? t('standalone.consent.can.apisAdmin') : t('standalone.consent.can.apisUser')}</li>
          <li>{t('standalone.consent.can.services')}</li>
          <li>{t('standalone.consent.can.credentials')}</li>
          <li>{t('standalone.consent.can.requests')}</li>
          <li>{t('standalone.consent.can.file')}</li>
        </Points>
      </Group>

      <Group title={t('standalone.consent.neverTitle')}>
        <Points>
          <li>{t('standalone.consent.never.secrets')}</li>
          <li>{t('standalone.consent.never.keys')}</li>
        </Points>
      </Group>

      {offered.length > 0 && (
        <Group title={t('standalone.consent.optionalTitle')}>
          <p className="t-muted">{t('standalone.consent.optionalLead')}</p>
          {offered.map((name) => (
            <Checkbox
              key={name}
              name={`capability-${name}`}
              label={t(CAPABILITY[name].label)}
              help={t(CAPABILITY[name].hint)}
              checked={granted.includes(name)}
              disabled={busy}
              onChange={(e) =>
                setGranted((current) => (e.target.checked ? [...current, name] : current.filter((held) => held !== name)))
              }
            />
          ))}
        </Group>
      )}

      <p className="t-meta">
        {t('standalone.consent.revoke')} {t('standalone.consent.expires', { time: formatTime(request.expiresAt) })}
      </p>

      {error && <Note tone="danger">{error}</Note>}

      {/* Neither button takes the focus on arrival: a delegation should not be one stray Enter away. */}
      <div className="standalone-actions">
        <Button variant="primary" block disabled={busy} loading={answering === 'approve'} onClick={() => void answer(true)}>
          {t('standalone.consent.approve')}
        </Button>
        <Button block disabled={busy} loading={answering === 'deny'} onClick={() => void answer(false)}>
          {t('standalone.consent.deny')}
        </Button>
      </div>
      <p className="sr-only" aria-live="polite">
        {leaving ? t('standalone.consent.returning') : ''}
      </p>
    </>
  );
}
