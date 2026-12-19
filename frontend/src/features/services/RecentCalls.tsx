import { paths } from '../../app/routes';
import { Badge, Card, Dash, EmptyState, ErrorState, Link, Table, type Column } from '../../components';
import { useI18n } from '../../i18n';

import type { Call, Calls } from './calls';

const SHOWN = 10;

/** When something last called, as a relative time with the exact date behind it. */
export function LastCall({ at }: { at: string | null | undefined }) {
  const { t, formatRelative, formatDateTime } = useI18n();
  if (at === null) return <span className="t-muted">{t('common.state.never')}</span>;
  if (!at) return <Dash />;
  return <time dateTime={at} title={formatDateTime(at)}>{formatRelative(at)}</time>;
}

/** The status the API (or Janus) answered with, as a badge: the number, never the colour alone. */
function Status({ call }: { call: Call }) {
  const { t } = useI18n();
  const code = call.statusCode;
  if (!code) return <Badge tone={call.outcome === 'SUCCESS' ? 'success' : 'danger'}>{call.outcome === 'SUCCESS' ? t('services.calls.ok') : t('services.calls.failed')}</Badge>;
  return <Badge tone={code < 400 ? 'success' : code < 500 ? 'warning' : 'danger'}>{code}</Badge>;
}

/**
 * The last ten calls of one service, or to one API: the card at the bottom of both detail pages.
 * `other` names the far side of each call, which is the column the page cannot state itself.
 */
export function RecentCalls({
  calls,
  filter,
  other,
  seeAll,
}: {
  calls: Calls;
  filter: (call: Call) => boolean;
  other: { header: string; name: (call: Call) => string | undefined };
  /** Activity, narrowed to this object. */
  seeAll: Record<string, string>;
}) {
  const { t, formatDateTime } = useI18n();
  const rows = calls.calls.filter(filter).slice(0, SHOWN);

  const columns: Column<Call>[] = [
    { key: 'time', header: t('services.calls.time'), cell: (call) => <time dateTime={call.occurredAt}>{formatDateTime(call.occurredAt)}</time> },
    { key: 'other', header: other.header, cell: (call) => other.name(call) },
    {
      key: 'request',
      header: t('services.calls.request'),
      cell: (call) =>
        call.requestMethod && (
          <span className="t-code">
            {call.requestMethod} {call.requestPath}
          </span>
        ),
    },
    { key: 'status', header: t('services.calls.status'), cell: (call) => <Status call={call} /> },
  ];

  return (
    <Card
      title={t('services.calls.title')}
      flush
      footer={
        <Link to={paths.activity(seeAll)} className="link">
          {t('services.calls.seeAll')}
        </Link>
      }
    >
      {calls.isError ? (
        <ErrorState onRetry={() => void calls.refetch()} retrying={calls.isFetching} />
      ) : (
        <Table
          label={t('services.calls.title')}
          columns={columns}
          rows={rows}
          rowKey={(call) => call.id}
          compact
          loading={calls.isPending}
          skeletonRows={3}
          empty={<EmptyState>{t('services.calls.empty')}</EmptyState>}
        />
      )}
    </Card>
  );
}
