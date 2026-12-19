import { Bell, X } from 'lucide-react';

import {
  useCredentials,
  useDismissNotification,
  useMarkNotificationsRead,
  useNotifications,
  type Credential,
  type Notification,
} from '../../api';
import { paths } from '../../app/routes';
import { Badge, Button, IconButton, Link, Popover, SkeletonLines } from '../../components';
import { useI18n, type MessageKey } from '../../i18n';
import { stageOf } from '../../lib/expiry';

import './notifications.css';

/**
 * The bell in every page header, and the popover it opens. The shell mounts it once, through the
 * header slot.
 *
 * Each item says how serious it is (in words), what happened and to which object, and offers one
 * link to the exact place it is acted on: the API's page for a secret, the approval page for a key
 * request. Looking at the list marks nothing read: that is a button.
 */

type Tone = 'neutral' | 'warning' | 'danger';
type Severity = 'CRITICAL' | 'WARN' | 'INFO';

const TONE: Record<Severity, Tone> = { CRITICAL: 'danger', WARN: 'warning', INFO: 'neutral' };
const STAGE: Record<string, Severity> = { EXPIRED: 'CRITICAL', WARNING: 'WARN', NOTICE: 'INFO' };

/** An expiry is the one kind with a stage and a date; a server that names no kind only raises those. */
const isExpiry = (item: Notification) => !item.kind || item.kind === 'CREDENTIAL_EXPIRY';

function severityOf(item: Notification): Severity {
  if (isExpiry(item) && item.stage && Object.hasOwn(STAGE, item.stage)) return STAGE[item.stage];
  const stated = String(item.severity ?? '').toUpperCase();
  // An unknown severity is information, not a crash.
  return stated === 'CRITICAL' || stated === 'WARN' ? stated : 'INFO';
}

const KNOWN = [
  'ENROLLMENT_REQUESTED_AGAIN',
  'ENROLLMENT_CONTESTED',
  'ENROLLMENT_REPLAYED',
  'ENROLLMENT_DELIVERED',
  'CREDENTIAL_REQUEST_EXPIRED',
  'MCP_GRANT_CEILING',
] as const;
type Known = (typeof KNOWN)[number];

const isKnown = (kind: string | undefined): kind is Known => (KNOWN as readonly string[]).includes(kind ?? '');

/** The page of the API a secret belongs to, or the list when the secret is gone. */
function apiPath(item: Notification, credentials: Credential[]): string {
  const secret = credentials.find((credential) => credential.id === item.credentialId);
  return secret ? paths.api(secret.providerId) : paths.apis;
}

/** Where an item is acted on, and the verb that leads there. */
function destination(item: Notification, credentials: Credential[]): { to: string; verb: MessageKey } | null {
  if (isExpiry(item)) return { to: apiPath(item, credentials), verb: 'activity.notifications.verb.replaceSecret' };
  switch (item.kind) {
    case 'ENROLLMENT_REQUESTED_AGAIN':
    case 'ENROLLMENT_CONTESTED':
      return { to: paths.enroll, verb: 'activity.notifications.verb.review' };
    case 'ENROLLMENT_REPLAYED':
    case 'ENROLLMENT_DELIVERED':
      return {
        to: item.applicationId ? paths.service(item.applicationId) : paths.services,
        verb: 'activity.notifications.verb.openService',
      };
    case 'CREDENTIAL_REQUEST_EXPIRED':
      return { to: apiPath(item, credentials), verb: 'activity.notifications.verb.openApi' };
    case 'MCP_GRANT_CEILING':
      return { to: paths.settings('assistants'), verb: 'activity.notifications.verb.openAssistants' };
    default:
      return null;
  }
}

export function NotificationsMenu() {
  const { t, tc } = useI18n();
  const feed = useNotifications();
  const unread = feed.data?.unread ?? 0;

  return (
    <Popover
      label={t('activity.notifications.title')}
      align="end"
      className="notif-panel"
      trigger={(props) => (
        <span className="notif-bell">
          <IconButton
            icon={Bell}
            label={
              unread > 0
                ? t('activity.notifications.bellUnread', { unread: tc('activity.notifications.unread', unread) })
                : t('common.notifications.label')
            }
            variant="secondary"
            {...props}
          />
          {unread > 0 && (
            <span className="notif-count" aria-hidden="true">
              {unread > 9 ? '9+' : unread}
            </span>
          )}
        </span>
      )}
    >
      {(close) => <Feed close={close} />}
    </Popover>
  );
}

function Feed({ close }: { close: () => void }) {
  const { t } = useI18n();
  const feed = useNotifications();
  // Only to find the API a secret belongs to; the list every other screen already holds.
  const credentials = useCredentials();
  const markRead = useMarkNotificationsRead();
  const dismiss = useDismissNotification();

  const items = feed.data?.items ?? [];
  const unread = feed.data?.unread ?? 0;
  const busy = markRead.isPending || dismiss.isPending;

  return (
    <>
      <div className="notif-head">
        <h2 className="t-strong">{t('activity.notifications.title')}</h2>
        {unread > 0 && (
          <Button variant="ghost" disabled={busy} onClick={() => markRead.mutate()}>
            {t('activity.notifications.markRead')}
          </Button>
        )}
      </div>

      {feed.isPending ? (
        <div className="p-4">
          <SkeletonLines />
        </div>
      ) : feed.isError ? (
        <div className="state" role="alert">
          <p className="state-text">{t('activity.notifications.error')}</p>
          <Button onClick={() => void feed.refetch()} loading={feed.isFetching}>
            {t('common.action.retry')}
          </Button>
        </div>
      ) : items.length === 0 ? (
        <p className="t-muted p-4">{t('activity.notifications.empty')}</p>
      ) : (
        <ul>
          {items.map((item) => (
            <Item key={item.id} item={item} credentials={credentials.data ?? []} busy={busy} onGo={close} onDismiss={() => dismiss.mutate(item.id)} />
          ))}
        </ul>
      )}
    </>
  );
}

function Item({
  item,
  credentials,
  busy,
  onGo,
  onDismiss,
}: {
  item: Notification;
  credentials: Credential[];
  busy: boolean;
  onGo: () => void;
  onDismiss: () => void;
}) {
  const { t, tEnum, formatRelative } = useI18n();
  const severity = severityOf(item);
  const name = item.applicationName ?? item.providerName ?? item.credentialName ?? '';

  let title: string;
  let body: string | undefined;
  if (isExpiry(item)) {
    // Worked out from the date where it is drawn, so a console left open overnight does not keep
    // announcing a deadline that has passed.
    const expired = item.expiresAt ? stageOf(item.expiresAt) === 'EXPIRED' : item.stage === 'EXPIRED';
    title = expired
      ? t('activity.notifications.expiry.expired', { name })
      : t('activity.notifications.expiry.soon', { name, when: item.expiresAt ? formatRelative(item.expiresAt) : '' }).trim();
  } else if (isKnown(item.kind)) {
    title = t(`activity.notifications.kind.${item.kind}`, { name });
    body = t(`activity.notifications.body.${item.kind}`);
  } else {
    // A kind this console does not know yet: said in the server's own words, with its object.
    title = [tEnum('activity.notifications.kind', String(item.kind)), name].filter(Boolean).join(': ');
  }

  const go = destination(item, credentials);

  return (
    <li className="notif-item">
      <div className="notif-text">
        <Badge tone={TONE[severity]}>{t(`activity.notifications.severity.${severity}`)}</Badge>
        <p className={item.readAt ? 't-body' : 't-strong'}>{title}</p>
        {body && <p className="t-meta">{body}</p>}
        {item.detail && !isExpiry(item) && <p className="t-code">{item.detail}</p>}
        <p className="t-meta">{formatRelative(item.createdAt)}</p>
        {go && (
          <Link to={go.to} className="link" onClick={onGo}>
            {t(go.verb)}
          </Link>
        )}
      </div>
      <IconButton icon={X} label={t('activity.notifications.dismiss', { name: title })} disabled={busy} onClick={onDismiss} />
    </li>
  );
}
