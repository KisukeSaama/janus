import type { Audit } from '../../api';
import { Badge, Dash } from '../../components';
import { useI18n } from '../../i18n';

import { toneOf } from './events';
import './activity.css';

/** When something happened, to the minute, in figures that line up down a column. */
export function EventTime({ at }: { at: string }) {
  const { formatDateTime } = useI18n();
  return (
    <time dateTime={at} className="t-num">
      {formatDateTime(at)}
    </time>
  );
}

/** When something last called: a relative time with the exact date behind it, or "Never". */
export function LastCall({ at }: { at: string | null | undefined }) {
  const { t, formatRelative, formatDateTime } = useI18n();
  if (at === null) return <span className="t-muted">{t('common.state.never')}</span>;
  if (!at) return <Dash />;
  return (
    <time dateTime={at} title={formatDateTime(at)}>
      {formatRelative(at)}
    </time>
  );
}

/** How an entry ended, in words, with the status the API (or Janus) answered when there is one. */
export function Outcome({ event }: { event: Pick<Audit, 'outcome' | 'statusCode'> }) {
  const { tEnum } = useI18n();
  return (
    <Badge tone={toneOf(event.outcome)}>
      {tEnum('activity.outcome', event.outcome)}
      {event.statusCode ? ` · ${event.statusCode}` : ''}
    </Badge>
  );
}

/**
 * The method and the path of a call. One line in a table; whole, wrapped, in the drawer. A table
 * cell asks `event.requestMethod` first: an entry with no request is an empty cell, drawn as a dash.
 */
export function RequestLine({ event, whole }: { event: Pick<Audit, 'requestMethod' | 'requestPath'>; whole?: boolean }) {
  return (
    <span className={whole ? 't-code activity-wrap' : 't-code activity-request'} title={whole ? undefined : event.requestPath}>
      <b>{event.requestMethod}</b> {event.requestPath}
    </span>
  );
}
