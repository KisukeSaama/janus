import { useRef, useState } from 'react';
import { AlertTriangle, Bell, Check, Info, ShieldAlert, X } from 'lucide-react';

import { useDismissNotification, useMarkNotificationsRead, useNotifications, type Notification } from '../../api';
import { ENROLL_PATH, openPath, type Page } from '../../app/routes';
import { ExpiryState } from '../../components';
import { useDismiss } from '../../hooks/useDismiss';
import { useI18n, type MessageKey } from '../../i18n';
import { STAGE_TONE } from '../../lib/expiry';

/**
 * What Janus has to say, for the operator who did open the console.
 *
 * The mail reaches whoever did not. This is the same announcements, read where the records are, and
 * it is deliberately not cleared by being looked at: a badge that disappears on a glance is how a
 * key expires anyway. Marking read and dismissing are both things you choose to do.
 *
 * It is not the deadline list, which is a section of the dashboard. An announcement is raised once
 * per stage and is answered by being read; a deadline stays true until a new date is stored. With
 * nothing announced this says so and points at the page that holds the standing state.
 *
 * Beside the deadlines it carries what the onboarding flow has to tell an owner about their own
 * records: a service asking for a key it already has, a used code presented again, a key delivered
 * and where to, a request for a secret that nobody answered. Each says what it means and offers the
 * one page where it is acted on, since several of them are the first sign of somebody else at work.
 */

const TONE_TEXT: Record<'bad' | 'warn' | 'info', string> = {
  bad: 'text-bad',
  warn: 'text-warn',
  info: 'text-text-3',
};

/** The backend's severities, drawn in the tones the expiry stages already use. */
const SEVERITY_TONE: Record<string, 'bad' | 'warn' | 'info'> = { CRITICAL: 'bad', WARN: 'warn', INFO: 'info' };

/** Said as well as coloured, so the tone is not the only place the severity is. */
const TONE_LABEL: Record<'bad' | 'warn' | 'info', MessageKey> = {
  bad: 'notifications.severity.critical',
  warn: 'notifications.severity.warning',
  info: 'notifications.severity.info',
};

/** An expiry is the one kind with a stage and a deadline; a server that names no kind only raises those. */
function isExpiry(notification: Notification): boolean {
  return !notification.kind || notification.kind === 'CREDENTIAL_EXPIRY';
}

function toneOf(notification: Notification): 'bad' | 'warn' | 'info' {
  if (isExpiry(notification) && notification.stage) return STAGE_TONE[notification.stage];
  // Own keys only, and read in any case: an unknown severity is information, not a crash.
  const severity = String(notification.severity ?? '').toUpperCase();
  return Object.hasOwn(SEVERITY_TONE, severity) ? SEVERITY_TONE[severity] : 'info';
}

function StageIcon({ notification }: { notification: Notification }) {
  const tone = toneOf(notification);
  // A replayed code is the one alert that means something holds a copy of what it should not.
  const Icon = tone === 'info' ? Info : notification.kind === 'ENROLLMENT_REPLAYED' ? ShieldAlert : AlertTriangle;
  return <Icon size={16} strokeWidth={2.25} aria-hidden="true" className={`mt-0.5 shrink-0 ${TONE_TEXT[tone]}`} />;
}

/**
 * What each alert says, and where it sends the reader. The title names the record; the line under
 * it says what it means and what to do, because an alert that only reports an event leaves the
 * reader to work out whether it is the good kind.
 */
type Alert = { title: MessageKey; body: MessageKey; go: MessageKey; to: Page | 'enroll' };

const ALERTS: Record<string, Alert> = {
  ENROLLMENT_REQUESTED_AGAIN: {
    title: 'notifications.alert.requestedAgainTitle',
    body: 'notifications.alert.requestedAgainBody',
    go: 'notifications.alert.goEnroll',
    to: 'enroll',
  },
  ENROLLMENT_CONTESTED: {
    title: 'notifications.alert.contestedTitle',
    body: 'notifications.alert.contestedBody',
    go: 'notifications.alert.goEnroll',
    to: 'enroll',
  },
  ENROLLMENT_REPLAYED: {
    title: 'notifications.alert.replayedTitle',
    body: 'notifications.alert.replayedBody',
    go: 'notifications.alert.goApplication',
    to: 'applications',
  },
  ENROLLMENT_DELIVERED: {
    title: 'notifications.alert.deliveredTitle',
    body: 'notifications.alert.deliveredBody',
    go: 'notifications.alert.goApplication',
    to: 'applications',
  },
  CREDENTIAL_REQUEST_EXPIRED: {
    title: 'notifications.alert.requestExpiredTitle',
    body: 'notifications.alert.requestExpiredBody',
    go: 'notifications.alert.goApis',
    to: 'credentials',
  },
  MCP_GRANT_CEILING: {
    title: 'notifications.alert.ceilingTitle',
    body: 'notifications.alert.ceilingBody',
    go: 'notifications.alert.goAssistants',
    to: 'agents',
  },
};

/** The record an announcement is about, by the name it had when it was raised. */
function subjectOf(notification: Notification): string {
  return notification.applicationName ?? notification.credentialName ?? notification.providerName ?? '';
}

/** The API a credential belongs to, under its name, as the expiry lines already show it. */
function apiOf(notification: Notification): string | undefined {
  return !notification.applicationName && notification.credentialName ? notification.providerName : undefined;
}

export function NotificationsMenu({ onNavigate }: { onNavigate?: (page: Page) => void }) {
  const { t, tc, formatAge } = useI18n();
  const feed = useNotifications();
  const markAllRead = useMarkNotificationsRead();
  const dismiss = useDismissNotification();

  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);

  useDismiss(open, wrapRef, triggerRef, () => setOpen(false));

  // A feed that cannot be read is not worth an error banner over the whole console; the
  // announcements are still in the audit trail and in the mail that carried them.
  const items = feed.data?.items ?? [];
  const unread = feed.data?.unread ?? 0;
  const busy = markAllRead.isPending || dismiss.isPending;
  const expiries = items.some(isExpiry);

  function go(to: Page | 'enroll') {
    setOpen(false);
    if (to === 'enroll') openPath(ENROLL_PATH);
    else onNavigate?.(to);
  }

  return (
    <div className="relative" ref={wrapRef}>
      <button
        ref={triggerRef}
        className="btn btn-secondary relative aspect-square px-0"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={
          unread > 0 ? `${t('notifications.label')}, ${tc('notifications.unread', unread)}` : t('notifications.label')
        }
        onClick={() => setOpen((o) => !o)}
      >
        <Bell size={16} strokeWidth={2} />
        {unread > 0 && (
          <span
            aria-hidden="true"
            className="stamp num absolute -right-1.5 -top-1.5 min-w-[1.15rem] rounded-[3px] bg-accent px-1 py-0.5 text-center text-on-accent"
          >
            {unread > 9 ? '9+' : unread}
          </span>
        )}
      </button>

      {open && (
        <div
          role="dialog"
          aria-label={t('notifications.title')}
          className="fixed inset-x-4 top-[calc(env(safe-area-inset-top)+4.5rem)] z-40 max-h-[calc(100svh-env(safe-area-inset-top)-5.5rem)] overflow-y-auto rounded-panel border border-line bg-surface shadow-overlay [animation:fade-in_140ms_var(--ease-out-quint)] sm:absolute sm:inset-x-auto sm:right-0 sm:top-[calc(100%+0.5rem)] sm:max-h-none sm:w-[min(24rem,calc(100vw-2rem))] sm:overflow-visible"
        >
          <div className="flex items-start justify-between gap-3 border-b border-line px-4 py-3">
            <div>
              <p className="text-sm font-semibold">{t('notifications.title')}</p>
              <p className="mt-0.5 text-xs text-text-2">{t('notifications.lead')}</p>
            </div>
            {unread > 0 && (
              <button
                className="btn btn-sm btn-quiet shrink-0"
                disabled={busy}
                onClick={() => markAllRead.mutate()}
              >
                {t('notifications.markAllRead')}
              </button>
            )}
          </div>

          {items.length === 0 ? (
            <div className="flex items-start gap-3 px-4 py-6">
              <Check size={17} strokeWidth={2.25} className="mt-0.5 shrink-0 text-ok" />
              <div>
                <p className="text-sm font-medium">{t('notifications.empty')}</p>
                <p className="mt-1 text-xs text-text-2">{t('notifications.emptyHint')}</p>
              </div>
            </div>
          ) : (
            <ul className="max-h-[min(26rem,calc(100svh-13rem))] divide-y divide-line overflow-y-auto">
              {items.map((item) => {
                const alert = !isExpiry(item) && item.kind && Object.hasOwn(ALERTS, item.kind) ? ALERTS[item.kind] : undefined;
                const subject = subjectOf(item);
                const api = apiOf(item);
                const severity = <span className="sr-only">{t(TONE_LABEL[toneOf(item)])}: </span>;
                return (
                  <li key={item.id} className="flex items-start gap-3 px-4 py-3">
                    <StageIcon notification={item} />
                    <div className="min-w-0 flex-1">
                      {alert ? (
                        <>
                          <p className={`text-sm ${item.readAt ? 'text-text-2' : 'font-medium'}`}>
                            {severity}
                            {t(alert.title, { name: subject })}
                          </p>
                          {api && <p className="mt-0.5 truncate text-xs text-text-2">{api}</p>}
                          <p className="mt-0.5 text-xs text-text-2">{t(alert.body)}</p>
                          {item.detail && <p className="data mt-1 break-all text-xs text-text-2">{item.detail}</p>}
                          {onNavigate && (
                            <button className="btn btn-sm btn-quiet -ml-2 mt-1" onClick={() => go(alert.to)}>
                              {t(alert.go)}
                            </button>
                          )}
                        </>
                      ) : isExpiry(item) ? (
                        <>
                          <p className={`truncate text-sm ${item.readAt ? 'text-text-2' : 'font-medium'}`}>
                            {severity}
                            {item.credentialName}
                          </p>
                          <p className="mt-0.5 truncate text-xs text-text-2">{item.providerName}</p>
                          <div className="mt-1.5">
                            <ExpiryState expiresAt={item.expiresAt} />
                          </div>
                        </>
                      ) : (
                        // A kind this console does not know yet: said in the backend's own words.
                        <>
                          <p className={`text-sm ${item.readAt ? 'text-text-2' : 'font-medium'}`}>
                            {severity}
                            {item.kind?.replaceAll('_', ' ').toLowerCase()}
                          </p>
                          {subject && <p className="mt-0.5 truncate text-xs text-text-2">{subject}</p>}
                        </>
                      )}
                      <p className="mt-1 text-2xs text-text-3">
                        {t('notifications.raised', { age: formatAge(item.createdAt) })}
                      </p>
                    </div>
                    <button
                      className="btn btn-sm btn-quiet -mr-2 aspect-square shrink-0 px-0"
                      disabled={busy}
                      aria-label={t('notifications.dismissLabel', { name: subject })}
                      onClick={() => dismiss.mutate(item.id)}
                    >
                      <X size={15} />
                    </button>
                  </li>
                );
              })}
            </ul>
          )}

          {expiries && onNavigate && (
            <div className="border-t border-line px-4 py-3">
              <button className="btn btn-sm btn-secondary w-full" onClick={() => go('credentials')}>
                {t('notifications.go')}
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
