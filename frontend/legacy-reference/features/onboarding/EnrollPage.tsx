import { useId, useState, type FormEvent } from 'react';
import { AlertTriangle, CheckCircle2, ShieldAlert, XCircle } from 'lucide-react';

import { ApiError, useDecideEnrollment, useEnrollment, type Enrollment, type Identity } from '../../api';
import { ENROLL_PATH, openPath, useLocation } from '../../app/routes';
import { Alert, Frame, Loading, Title } from '../../app/Standalone';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

/**
 * A service asking for its key, and the person who decides whether it gets one.
 *
 * A service registered by an assistant is never handed its key by that assistant: at first boot it
 * runs the device grant itself, prints a short code and this address in its own log, and waits. This
 * page is where the code is entered — or confirmed, when the address already carries it — and where
 * the request is approved or denied. The key then goes from Janus to the service directly, and is
 * never on this screen either.
 *
 * What the page has to defend against is the device grant's known weakness: a person approving a
 * code somebody else started. So it leads with the comparison — is this the code your service
 * printed? — then shows the evidence Janus has about the requester, and says plainly when the
 * request looks like a takeover (the service already had a key) or a race (several requests are
 * waiting for it). In both cases it recommends denying, and makes denying the prominent button.
 */
export function EnrollPage({ identity }: { identity: Identity }) {
  const { t } = useI18n();
  // The address is read once. From then on the code is this page's state, written back into the
  // address so a reload lands on the same request rather than on an empty field.
  const [code, setCode] = useState(() => normalize(new URLSearchParams(window.location.search).get('code') ?? ''));

  function choose(next: string) {
    setCode(next);
    openPath(next ? `${ENROLL_PATH}?code=${display(next)}` : ENROLL_PATH, { replace: true });
  }

  return (
    <Frame identity={identity} tagline={t('enroll.tagline')}>
      {code.length === CODE_LENGTH ? (
        <Request code={code} onOther={() => choose('')} />
      ) : (
        <CodeEntry initial={code} onSubmit={choose} />
      )}
    </Frame>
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
  const fieldId = useId();
  const hintId = useId();
  const [value, setValue] = useState(display(initial));
  const [error, setError] = useState('');

  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const code = normalize(value);
    if (code.length !== CODE_LENGTH || !ALPHABET.test(code)) {
      setError(t('enroll.codeInvalid'));
      return;
    }
    onSubmit(code);
  }

  return (
    <>
      <p className="stamp mb-2 text-accent-text">{t('enroll.stamp')}</p>
      <Title>{t('enroll.entryTitle')}</Title>
      <p className="mt-1.5 text-sm text-text-2">{t('enroll.entryIntro')}</p>

      <form className="mt-6" onSubmit={submit} noValidate>
        <label htmlFor={fieldId} className="stamp mb-2 block text-text-2">
          {t('enroll.codeLabel')}
        </label>
        <input
          id={fieldId}
          name="code"
          className="field data text-base uppercase tracking-[0.12em]"
          autoComplete="off"
          autoCorrect="off"
          autoCapitalize="characters"
          spellCheck={false}
          inputMode="text"
          maxLength={12}
          placeholder="WDJB-MJHT"
          aria-describedby={hintId}
          aria-invalid={error ? true : undefined}
          value={value}
          onChange={(e) => setValue(e.target.value)}
        />
        <p id={hintId} className="mt-1.5 text-xs text-text-2">
          {t('enroll.codeHint')}
        </p>
        {error && <Alert>{error}</Alert>}
        <div className="mt-6 border-t border-line pt-5">
          <button type="submit" className="btn btn-primary w-full">
            {t('enroll.lookUp')}
          </button>
        </div>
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
  if (enrollment.isPending) return <Loading label={t('enroll.loading')} />;

  if (enrollment.isError) {
    if (enrollment.error instanceof ApiError && enrollment.error.status === 404) {
      return (
        <>
          <Title>{t('enroll.notFoundTitle')}</Title>
          <p className="mt-2 text-sm text-text-2">{t('enroll.notFoundBody', { code: display(code) })}</p>
          <p className="mt-2 text-sm text-text-2">{t('enroll.notFoundNext')}</p>
          <button type="button" className="btn btn-secondary mt-6 w-full" onClick={onOther}>
            {t('enroll.other')}
          </button>
        </>
      );
    }
    return (
      <>
        <Title>{t('enroll.failedTitle')}</Title>
        <Alert>{describe(enrollment.error)}</Alert>
        <button type="button" className="btn btn-secondary mt-6 w-full" onClick={() => void enrollment.refetch()}>
          {t('enroll.retry')}
        </button>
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
  const { t, tc, formatTimestamp, formatTime, formatAge } = useI18n();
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
      // it now is — the warning that explains a race, under this sentence, or the outcome instead.
      setError(describe(x));
      setAnswering(null);
    }
  }

  const busy = answering !== null;
  const label = (which: 'approve' | 'deny') => (answering === which ? t('common.working') : t(`enroll.${which}`));

  return (
    <>
      <p className="stamp mb-2 text-accent-text">{t('enroll.stamp')}</p>
      <Title>{t('enroll.title', { app: enrollment.applicationName })}</Title>
      <p className="mt-1.5 text-sm text-text-2">{t('enroll.intro')}</p>

      {/* The comparison first: it is the one check that defeats somebody else's code sent as a link. */}
      <div className="mt-6 rounded-panel border border-line bg-sunk px-4 py-3.5">
        <p className="stamp text-text-2">{t('enroll.codeLabel')}</p>
        <p className="data mt-1 text-[1.3125rem] font-semibold tracking-[0.12em]">{display(code)}</p>
        <p className="mt-1.5 text-xs text-text-2">{t('enroll.compare')}</p>
      </div>

      <dl className="mt-5 grid grid-cols-[auto_1fr] gap-x-6 gap-y-3 border-y border-line py-4 text-sm">
        <dt className="text-text-2">{t('enroll.service')}</dt>
        <dd className="min-w-0">
          <p className="font-medium">{enrollment.applicationName}</p>
          <p className="data mt-0.5 break-all text-xs text-text-2">{enrollment.applicationId}</p>
        </dd>

        <dt className="text-text-2">{t('enroll.address')}</dt>
        <dd className="data min-w-0 break-all font-medium">
          {enrollment.requesterAddress || <span className="font-normal text-text-3">{t('enroll.agentNone')}</span>}
        </dd>

        <dt className="text-text-2">{t('enroll.agent')}</dt>
        <dd className="data min-w-0 break-all text-xs leading-5">
          {enrollment.requesterAgent || <span className="text-text-3">{t('enroll.agentNone')}</span>}
        </dd>

        <dt className="text-text-2">{t('enroll.requested')}</dt>
        <dd className="min-w-0">
          <span className="data">{formatTimestamp(enrollment.requestedAt)}</span>
          <span className="ml-2 text-xs text-text-2">{formatAge(enrollment.requestedAt)}</span>
        </dd>

        <dt className="text-text-2">{t('enroll.expires')}</dt>
        <dd className="data min-w-0">{formatTime(enrollment.expiresAt)}</dd>
      </dl>

      <p className="mt-3 text-xs text-text-2">{t('enroll.evidence')}</p>

      {enrollment.alreadyEnrolled && (
        <Warning tone="warn" title={t('enroll.rekeyTitle')}>
          {t('enroll.rekeyBody')}
        </Warning>
      )}
      {contested && (
        <Warning tone="bad" title={tc('enroll.contestedTitle', enrollment.otherPending)}>
          {t('enroll.contestedBody')}
        </Warning>
      )}

      {error && <Alert>{error}</Alert>}

      {/*
       * Neither button takes the focus on arrival. Approve sits where a primary action sits
       * everywhere else, unless the page recommends denying: then Deny is the filled one, so the
       * recommended action looks like one. While several requests wait, approving is not offered at
       * all, since the server would refuse it.
       */}
      <div className="mt-6 flex flex-col-reverse gap-2 border-t border-line pt-5 sm:flex-row sm:justify-end">
        <button
          type="button"
          className={`btn ${suspicious ? 'btn-primary' : 'btn-secondary'}`}
          disabled={busy}
          onClick={() => void answer(false)}
        >
          {label('deny')}
        </button>
        <button
          type="button"
          className={`btn ${suspicious ? 'btn-secondary' : 'btn-primary'}`}
          disabled={busy || contested}
          onClick={() => void answer(true)}
        >
          {label('approve')}
        </button>
      </div>
      <p className="mt-4 text-center text-xs text-text-3">
        <button type="button" className="rounded-[3px] underline underline-offset-2 hover:text-text" onClick={onOther}>
          {t('enroll.notMine')}
        </button>
      </p>
    </>
  );
}

function Warning({ tone, title, children }: { tone: 'warn' | 'bad'; title: string; children: string }) {
  const skin = tone === 'bad' ? 'border-bad/40 bg-bad-wash' : 'border-warn/45 bg-warn-wash';
  const Icon = tone === 'bad' ? ShieldAlert : AlertTriangle;
  return (
    <div role="note" className={`mt-4 flex items-start gap-2.5 rounded-panel border px-3.5 py-3 text-sm ${skin}`}>
      <Icon size={16} strokeWidth={2} className={`mt-0.5 shrink-0 ${tone === 'bad' ? 'text-bad' : 'text-warn'}`} aria-hidden="true" />
      <span>
        <strong className="font-semibold">{title}</strong> {children}
      </span>
    </div>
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
  const [, navigate] = useLocation();
  const ok = status === 'approved' || status === 'delivered';
  const Icon = ok ? CheckCircle2 : XCircle;
  return (
    <>
      <p className={`stamp mb-2 flex items-center gap-1.5 ${ok ? 'text-ok' : 'text-text-2'}`}>
        <Icon size={13} strokeWidth={2.5} aria-hidden="true" />
        {t(`enroll.status.${status}`)}
      </p>
      <Title>{t(`enroll.outcome.${status}Title`)}</Title>
      <p className="mt-2 text-sm text-text-2" role="status">
        {t(`enroll.outcome.${status}Body`)}
      </p>
      {withdraw && <WithdrawApproval {...withdraw} />}
      <div className="mt-6 flex flex-col gap-2 sm:flex-row">
        <button type="button" className="btn btn-secondary flex-1" onClick={onOther}>
          {t('enroll.other')}
        </button>
        <button
          type="button"
          className="btn btn-secondary flex-1"
          onClick={() => navigate({ page: 'applications' }, { replace: true })}
        >
          {t('enroll.openApplications')}
        </button>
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
    <div className="mt-5 border-t border-line pt-4">
      <p className="text-xs text-text-2">{t('enroll.withdrawHint')}</p>
      {error && <Alert>{error}</Alert>}
      <button type="button" className="btn btn-sm btn-secondary mt-3" disabled={decide.isPending} onClick={() => void deny()}>
        {decide.isPending ? t('common.working') : t('enroll.withdraw')}
      </button>
    </div>
  );
}
