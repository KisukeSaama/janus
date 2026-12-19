import { useAudit, type Audit } from '../../api';
import { paths } from '../../app/routes';
import { Card, EmptyState, ErrorState, Link, Table, type Column } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

import { EventTime, Outcome, RequestLine } from './parts';

const SHOWN = 10;

/**
 * The last ten calls of one service, or to one API: the card at the bottom of both detail pages.
 * The server narrows the journal; `other` names the far side of each call, which is the one column
 * the page cannot state itself, and links to it.
 */
export function RecentCalls({
  scope,
  other,
}: {
  /** Whose calls: one service's, or those made to one API. */
  scope: { service: string } | { api: string };
  other: { header: string; name: (call: Audit) => string | undefined; to: (call: Audit) => string | undefined };
}) {
  const { t, formatDuration } = useI18n();
  const describe = useErrorMessage();
  const calls = useAudit(0, SHOWN, 'service' in scope ? { kind: 'gateway', applicationId: scope.service } : { kind: 'gateway', providerId: scope.api });

  const columns: Column<Audit>[] = [
    { key: 'time', header: t('activity.col.time'), cell: (call) => <EventTime at={call.occurredAt} /> },
    {
      key: 'other',
      header: other.header,
      cell: (call) => {
        const name = other.name(call);
        const to = other.to(call);
        return name && to ? (
          <Link to={to} className="link">
            {name}
          </Link>
        ) : (
          name
        );
      },
    },
    { key: 'request', header: t('activity.col.request'), cell: (call) => (call.requestMethod ? <RequestLine event={call} /> : null) },
    { key: 'status', header: t('activity.col.status'), cell: (call) => <Outcome event={call} /> },
    {
      key: 'duration',
      header: t('activity.col.duration'),
      numeric: true,
      // A call recorded before durations were measured has none: the cell is a dash.
      cell: (call) => (call.durationMs == null ? null : formatDuration(call.durationMs)),
    },
  ];

  return (
    <Card
      title={t('activity.recent.title')}
      flush
      footer={
        <Link to={paths.activity(scope)} className="link">
          {t('activity.recent.seeAll')}
        </Link>
      }
    >
      {calls.isError ? (
        <ErrorState message={describe(calls.error)} onRetry={() => void calls.refetch()} retrying={calls.isFetching} />
      ) : (
        <Table
          label={t('activity.recent.title')}
          columns={columns}
          rows={calls.data?.content ?? []}
          rowKey={(call) => call.id}
          compact
          loading={calls.isPending}
          skeletonRows={3}
          empty={<EmptyState>{t('activity.recent.empty')}</EmptyState>}
        />
      )}
    </Card>
  );
}
