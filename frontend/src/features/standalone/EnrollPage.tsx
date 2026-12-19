import { useState, type FormEvent } from 'react';

import { ApiError, useDecideEnrollment, useEnrollment, type Enrollment, type Identity } from '../../api';
import { navigate, paths } from '../../app/routes';
import { StandaloneLayout, StandaloneTitle } from '../../app/StandaloneLayout';
import { Button, DefinitionList, Field, Input, Note } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

import { Loading } from './parts';

/**
 * A service asking for its key, and the person who decides whether it gets one.
 *
 * At first boot a service prints a short code and this address in its own log, and waits. This page
 * is where the code is entered (or confirmed, when the address already carries it) and where the
 * request is approved or denied. The key then goes from Janus to the service directly, and is never
 * on this screen.
 *
 * What the page defends against is a person approving a code somebody else started. So it leads
 * with the comparison, then shows the evidence Janus has about the requester, and says plainly when
 * the request looks like a takeover (the service already had a key) or a race (several requests are
 * waiting for it). In both cases it recommends denying, and makes denying the primary button.
 */
export function EnrollPage({ identity }: { identity: Identity }) {
  // The address is read once. From then on the code is this page's state, written back into the
  // address so a reload lands on the same request rather than on an empty field.
  const [code, setCode] = useState(() => normalize(new URLSearchParams(window.location.search).get('code') ?? ''));

  function choose(next: string) {
    setCode(next);
    navigate(next ? `${paths.enroll}?code=${display(next)}` : paths.enroll, { replace: true });
  }

  return (
    <StandaloneLayout identity={identity}>
      {code.length === CODE_LENGTH ? <Request code={code} onOther={() => choose('')} /> : <CodeEntry initial={code} onSubmit={choose} />}
    </StandaloneLayout>
  );
}

/* ── The code ─────────────────────────────────────────────────────────── */

/** RFC 8628's base-20 alphabet: consonants only, so a code cannot spell a word or mistake 0 for O. */
const ALPHABET = /^[BCDFGHJKLMNPQRSTVWXZ]+$/;
const CODE_LENGTH = 8;

/** What a person types, reduced to what the server compares: dashes, spaces and case are not part of it. */
function normalize(raw: string): string {
  return raw.toUpperCase().replace(/[^A-Z]/g, '');
}

/** The code as the service printed it, in two halves a person can hold in their head. */
function display(code: string): string {
  return code.length === CODE_LENGTH ? `${code.slice(0, 4)}-${code.slice(4)}` : code;
}

function CodeEntry({ initial, onSubmit }: { initial: string; onSubmit: (code: string) => void }) {
  const { t } = useI18n();
  const [value, setValue] = useState(display(initial));
  const [error, setError] = useState('');

  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const code = normalize(value);
    if (code.length !== CODE_LENGTH || !ALPHABET.test(code)) {
      setError(t('standalone.enroll.codeInvalid'));
      return;
    }
    onSubmit(code);
  }

  return (
    <>
      <StandaloneTitle>{t('standalone.enroll.entryTitle')}</StandaloneTitle>
      <form className="stack" onSubmit={submit} noValidate>
        <Field label={t('standalone.enroll.codeLabel')} help={t('standalone.enroll.codeHint')} error={error || undefined}>
          <Input
            name="code"
            code
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="characters"
            spellCheck={false}
            maxLength={12}
            placeholder="WDJB-MJHT"
            value={value}
            onChange={(e) => setValue(e.target.value)}
          />
        </Field>
        <Button type="submit" variant="primary" block>
          {t('standalone.enroll.lookUp')}
        </Button>
      </form>
    </>
  );
}

/* ── The request ──────────────────────────────────────────────────────── */

function Request({ code, onOther }: { code: string; onOther: () => void }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const enrollment = useEnrollment(code);
  /** This page's own answer, kept so the outcome is said in its words while the record refetches. */
  const [decided, setDecided] = useState<'approved' | 'denied' | null>(null);

  // Approved is not final until the service has collected its key: until then it can be denied after
  // all. A refusal of that (it was collected, or lapsed, meanwhile) hands back to the record.
  const withdraw = { code, onWithdrawn: () => setDecided('denied'), onStale: () => setDecided(null) };

  if (decided) return <Outcome status={decided} onOther={onOther} withdraw={decided === 'approved' ? withdraw : undefined} />;
  if (enrollment.isPending) return <Loading label={t('standalone.enroll.loading')} />;

  if (enrollment.isError) {
    if (enrollment.error instanceof ApiError && enrollment.error.status === 404) {
      return (
        <>
          <StandaloneTitle>{t('standalone.enroll.notFoundTitle')}</StandaloneTitle>
          <p className="t-muted">{t('standalone.enroll.notFoundBody', { code: display(code) })}</p>
          <p className="t-muted">{t('standalone.enroll.notFoundNext')}</p>
          <Button block onClick={onOther}>
            {t('standalone.enroll.other')}
          </Button>
        </>
      );
    }
    return (
      <>
        <StandaloneTitle>{t('standalone.enroll.failedTitle')}</StandaloneTitle>
        <Note tone="danger">{describe(enrollment.error)}</Note>
        <Button block onClick={() => void enrollment.refetch()}>
          {t('standalone.enroll.retry')}
        </Button>
      </>
    );
  }

  const record = enrollment.data;
  if (record.status !== 'pending') {
    return <Outcome status={record.status} onOther={onOther} withdraw={record.status === 'approved' ? withdraw : undefined} />;
  }
  return <Decision code={code} enrollment={record} onDecided={setDecided} onOther={onOther} />;
}

function Decision({
  code,
  enrollment,
  onDecided,
  onOther,
}: {
  code: string;
  enrollment: Enrollment;
  onDecided: (answer: 'approved' | 'denied') => void;
  onOther: () => void;
}) {
  const { t, tc, formatDateTime, formatTime, formatRelative } = useI18n();
  const describe = useErrorMessage();
  const decide = useDecideEnrollment();
  const [error, setError] = useState('');
  const [answering, setAnswering] = useState<'approve' | 'deny' | null>(null);

  const contested = enrollment.otherPending > 0;
  const suspicious = contested || enrollment.alreadyEnrolled;

  async function answer(approve: boolean) {
    setError('');
    setAnswering(approve ? 'approve' : 'deny');
    try {
      await decide.mutateAsync({ userCode: code, approve });
      onDecided(approve ? 'approved' : 'denied');
    } catch (x) {
      // A refused answer is a request that changed meanwhile: a second one arrived, it lapsed, or it
      // was answered from another tab. The refetch the mutation triggers redraws the page as what
      // it now is.
      setError(describe(x));
      setAnswering(null);
    }
  }

  const busy = answering !== null;
  const unknown = <span className="t-muted">{t('standalone.enroll.agentNone')}</span>;

  const approve = (
    <Button
      key="approve"
      variant={suspicious ? 'secondary' : 'primary'}
      block
      disabled={busy || contested}
      loading={answering === 'approve'}
      onClick={() => void answer(true)}
    >
      {t('standalone.enroll.approve')}
    </Button>
  );
  const deny = (
    <Button
      key="deny"
      variant={suspicious ? 'primary' : 'secondary'}
      block
      disabled={busy}
      loading={answering === 'deny'}
      onClick={() => void answer(false)}
    >
      {t('standalone.enroll.deny')}
    </Button>
  );

  return (
    <>
      <StandaloneTitle>{t('standalone.enroll.title', { app: enrollment.applicationName })}</StandaloneTitle>

      {/* The comparison first: it is the one check that defeats somebody else's code sent as a link. */}
      <div className="field">
        <span className="field-label">{t('standalone.enroll.codeLabel')}</span>
        <p className="code-display">{display(code)}</p>
        <p className="field-help">{t('standalone.enroll.compare')}</p>
      </div>

      <DefinitionList
        items={[
          {
            term: t('standalone.enroll.service'),
            value: (
              <>
                <p className="t-strong">{enrollment.applicationName}</p>
                <p className="t-code t-muted">{enrollment.applicationId}</p>
              </>
            ),
          },
          { term: t('standalone.enroll.address'), value: enrollment.requesterAddress ? <span className="t-code">{enrollment.requesterAddress}</span> : unknown },
          { term: t('standalone.enroll.agent'), value: enrollment.requesterAgent ? <span className="t-code">{enrollment.requesterAgent}</span> : unknown },
          {
            term: t('standalone.enroll.requested'),
            value: (
              <>
                {formatDateTime(enrollment.requestedAt)} <span className="t-meta">{formatRelative(enrollment.requestedAt)}</span>
              </>
            ),
          },
          { term: t('standalone.enroll.expires'), value: formatTime(enrollment.expiresAt) },
        ]}
      />

      <p className="t-meta">{t('standalone.enroll.evidence')}</p>

      {enrollment.alreadyEnrolled && (
        <Note tone="warning" role="note">
          <strong className="font-semibold">{t('standalone.enroll.rekeyTitle')}</strong> {t('standalone.enroll.rekeyBody')}
        </Note>
      )}
      {contested && (
        <Note tone="danger" role="note">
          <strong className="font-semibold">{tc('standalone.enroll.contestedTitle', enrollment.otherPending)}</strong>{' '}
          {t('standalone.enroll.contestedBody')}
        </Note>
      )}

      {error && <Note tone="danger">{error}</Note>}

      {/*
       * Neither button takes the focus on arrival. The recommended answer is the primary one and
       * comes first: Approve, unless the page recommends denying. While several requests wait,
       * approving is not offered at all, since the server would refuse it.
       */}
      <div className="standalone-actions">{suspicious ? [deny, approve] : [approve, deny]}</div>
      <p className="standalone-foot t-meta">
        <button type="button" className="link" onClick={onOther}>
          {t('standalone.enroll.notMine')}
        </button>
      </p>
    </>
  );
}

type Withdraw = { code: string; onWithdrawn: () => void; onStale: () => void };

/** What is true once the request is no longer waiting, whoever answered it. */
function Outcome({
  status,
  onOther,
  withdraw,
}: {
  status: Exclude<Enrollment['status'], 'pending'>;
  onOther: () => void;
  /** Offered while an approval waits to be collected, which is the last moment it can be taken back. */
  withdraw?: Withdraw;
}) {
  const { t } = useI18n();
  const ok = status === 'approved' || status === 'delivered';
  return (
    <>
      <StandaloneTitle>{t(`standalone.enroll.outcome.${status}Title`)}</StandaloneTitle>
      <Note tone={ok ? 'success' : 'neutral'} role="status">
        {t(`standalone.enroll.outcome.${status}Body`)}
      </Note>
      {withdraw && <WithdrawApproval {...withdraw} />}
      <div className="standalone-actions">
        <Button block onClick={onOther}>
          {t('standalone.enroll.other')}
        </Button>
        <Button block onClick={() => navigate(paths.services, { replace: true })}>
          {t('standalone.enroll.openApplications')}
        </Button>
      </div>
    </>
  );
}

/**
 * Denying an approval the service has not collected yet. The server accepts a denial until the key
 * is delivered, so a person who realises they approved the wrong code is not left watching it go.
 */
function WithdrawApproval({ code, onWithdrawn, onStale }: Withdraw) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const decide = useDecideEnrollment();
  const [error, setError] = useState('');

  async function deny() {
    setError('');
    try {
      await decide.mutateAsync({ userCode: code, approve: false });
      onWithdrawn();
    } catch (x) {
      // Collected or lapsed meanwhile: the record, refetched, says which.
      if (x instanceof ApiError && x.status === 409) onStale();
      else setError(describe(x));
    }
  }

  return (
    <>
      <p className="t-meta">{t('standalone.enroll.withdrawHint')}</p>
      {error && <Note tone="danger">{error}</Note>}
      <Button variant="destructive" block loading={decide.isPending} onClick={() => void deny()}>
        {t('standalone.enroll.withdraw')}
      </Button>
    </>
  );
}
