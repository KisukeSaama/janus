import { useMemo, type ReactNode } from 'react';
import { Download } from 'lucide-react';

import { useApplications, useAudit, useAuditExport, useProviders } from '../../api';
import { navigate, paths, useSearchParams } from '../../app/routes';
import type { PageProps } from '../../app/types';
import {
  Badge,
  Button,
  Card,
  CopyField,
  DefinitionList,
  Drawer,
  EmptyState,
  ErrorState,
  FilterTag,
  Link,
  Page,
  PageHeader,
  Pagination,
  SearchInput,
  SegmentedControl,
  Select,
  Table,
  tabId,
  Tabs,
  Toolbar,
  ToolbarEnd,
  useToast,
  type Column,
  type DefinitionItem,
} from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

import {
  DEFAULT_PERIOD,
  isCall,
  matches,
  OUTCOMES,
  parseDetail,
  periodStart,
  PERIODS,
  toneOf,
  type ActivityEvent,
  type Names,
  type Outcome,
  type Period,
} from './events';
import './activity.css';

/** As many entries as the server hands over at once: the filters it does not apply are applied to them here. */
export const PAGE_SIZE = 200;
/** What one export carries, the ceiling the server enforces. */
const EXPORT_LIMIT = 10_000;

type Tab = 'calls' | 'journal';

/**
 * What went through the gateway, and who changed what. Every filter is in the address, so a narrowed
 * view is a link: the service and API pages lead here with `?service=` and `?api=`.
 */
export function ActivityPage(_props: PageProps) {
  const { t, tEnum, formatDateTime, formatDuration, formatNumber } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const params = useSearchParams();

  const tab: Tab = params.get('tab') === 'journal' ? 'journal' : 'calls';
  const query = params.get('q') ?? '';
  const outcome = (OUTCOMES as readonly string[]).includes(params.get('outcome') ?? '') ? (params.get('outcome') as Outcome) : 'all';
  const period = (PERIODS as readonly string[]).includes(params.get('period') ?? '') ? (params.get('period') as Period) : DEFAULT_PERIOD;
  const service = tab === 'calls' ? (params.get('service') ?? '') : '';
  const api = tab === 'calls' ? (params.get('api') ?? '') : '';
  const page = Math.max(0, Number.parseInt(params.get('page') ?? '1', 10) - 1 || 0);
  const selected = params.get('entry');

  /** Writes filters into the address. Any change but the page itself goes back to the first page. */
  function change(changes: Record<string, string | null>) {
    const next = new URLSearchParams(params);
    if (!('page' in changes) && !('entry' in changes)) next.delete('page');
    for (const [name, value] of Object.entries(changes)) {
      if (value) next.set(name, value);
      else next.delete(name);
    }
    navigate(paths.activity(Object.fromEntries(next)), { replace: true });
  }

  // Stamped when the period is chosen, not on every render: a bound that slides would renumber the
  // pages under the reader.
  const from = useMemo(() => periodStart(period), [period]);
  const filter = { outcome: outcome === 'all' ? undefined : outcome, from };

  const events = useAudit(page, PAGE_SIZE, filter);
  const exporting = useAuditExport();
  const services = useApplications();
  const providers = useProviders();

  const names: Names = useMemo(
    () => ({
      services: new Map((services.data ?? []).map((s) => [s.id, s.name])),
      apis: new Map((providers.data ?? []).map((p) => [p.id, p.name])),
    }),
    [services.data, providers.data],
  );

  const loaded = (events.data?.content ?? []) as ActivityEvent[];
  const rows = loaded.filter((event) => (tab === 'calls') === isCall(event)).filter((event) => matches(event, { query, service, api }, names));
  const totalPages = events.data?.totalPages ?? 0;
  const narrowed = Boolean(query.trim() || service || api);
  const entry = selected ? loaded.find((event) => event.id === selected) : undefined;

  const serviceName = (event: ActivityEvent) =>
    event.actorId ? (names.services.get(event.actorId) ?? (services.isSuccess ? t('activity.actor.deletedService') : '')) : '';
  const apiName = (event: ActivityEvent) =>
    event.providerId ? (names.apis.get(event.providerId) ?? (providers.isSuccess ? t('activity.actor.deletedApi') : '')) : '';
  const actor = (event: ActivityEvent) =>
    event.actorType === 'SYSTEM' ? t('activity.actor.system') : event.actorType === 'APPLICATION' ? serviceName(event) : (event.actorLabel ?? '');

  const status = (event: ActivityEvent) => (
    <Badge tone={toneOf(event.outcome)}>
      {tEnum('activity.outcome', event.outcome)}
      {event.statusCode ? ` · ${event.statusCode}` : ''}
    </Badge>
  );
  const request = (event: ActivityEvent) =>
    event.requestMethod ? (
      <span className="t-code activity-request" title={event.requestPath}>
        <b>{event.requestMethod}</b> {event.requestPath}
      </span>
    ) : null;
  const time = (event: ActivityEvent) => <span className="t-num activity-nowrap">{formatDateTime(event.occurredAt)}</span>;

  const callColumns: Column<ActivityEvent>[] = [
    { key: 'time', header: t('activity.col.time'), cell: time },
    { key: 'service', header: t('activity.col.service'), cell: serviceName },
    { key: 'api', header: t('activity.col.api'), cell: apiName },
    { key: 'request', header: t('activity.col.request'), cell: request },
    { key: 'status', header: t('activity.col.status'), cell: status },
    // Today's server records no duration; the column appears with the first entry that carries one.
    ...(rows.some((event) => event.durationMs !== undefined)
      ? [
          {
            key: 'duration',
            header: t('activity.col.duration'),
            numeric: true,
            cell: (event: ActivityEvent) => (event.durationMs === undefined ? null : formatDuration(event.durationMs)),
          },
        ]
      : []),
  ];

  const journalColumns: Column<ActivityEvent>[] = [
    { key: 'time', header: t('activity.col.time'), cell: time },
    { key: 'action', header: t('activity.col.action'), cell: (event) => <span className="t-strong">{tEnum('activity.action', event.action)}</span> },
    { key: 'by', header: t('activity.col.by'), cell: actor },
    { key: 'detail', header: t('activity.col.detail'), cell: (event) => (event.detail ? <span className="activity-clip">{event.detail}</span> : null) },
    { key: 'outcome', header: t('activity.col.outcome'), cell: status },
  ];

  const empty = narrowed
    ? totalPages > 1
      ? t('activity.empty.filteredPage')
      : t('activity.empty.filtered')
    : outcome !== 'all'
      ? t('activity.empty.filtered')
      : tab === 'calls'
        ? t('activity.empty.calls')
        : t('activity.empty.journal');

  return (
    <Page>
      <PageHeader title={t('activity.title')} />
      <Tabs
        label={t('activity.tabs.label')}
        tabs={[
          { id: 'calls', label: t('activity.tabs.calls') },
          { id: 'journal', label: t('activity.tabs.journal') },
        ]}
        value={tab}
        onChange={(id) => change({ tab: id === 'journal' ? id : null, entry: null, page: null })}
      />

      <div role="tabpanel" aria-labelledby={tabId(tab)} className="section">
        <Toolbar>
          <SearchInput value={query} onChange={(value) => change({ q: value })} label={t('activity.search.label')} placeholder={t(`activity.search.${tab}`)} />
          <SegmentedControl
            label={t('activity.outcome.label')}
            options={[{ value: 'all', label: t('activity.outcome.all') }, ...OUTCOMES.map((value) => ({ value, label: t(`activity.outcome.${value}`) }))]}
            value={outcome}
            onChange={(value) => change({ outcome: value === 'all' ? null : value })}
          />
          {tab === 'calls' && (
            <>
              <Select
                quiet
                aria-label={t('activity.filter.service')}
                placeholder={t('activity.filter.allServices')}
                options={[...names.services].map(([value, label]) => ({ value, label })).sort((a, b) => a.label.localeCompare(b.label))}
                value={names.services.has(service) ? service : ''}
                onChange={(event) => change({ service: event.target.value })}
              />
              <Select
                quiet
                aria-label={t('activity.filter.api')}
                placeholder={t('activity.filter.allApis')}
                options={[...names.apis].map(([value, label]) => ({ value, label })).sort((a, b) => a.label.localeCompare(b.label))}
                value={names.apis.has(api) ? api : ''}
                onChange={(event) => change({ api: event.target.value })}
              />
            </>
          )}
          <SegmentedControl
            label={t('activity.period.label')}
            options={PERIODS.map((value) => ({ value, label: t(`activity.period.${value}`) }))}
            value={period}
            onChange={(value) => change({ period: value === DEFAULT_PERIOD ? null : value })}
          />
          <ToolbarEnd>
            <Button
              icon={Download}
              loading={exporting.isPending}
              disabled={loaded.length === 0}
              title={(events.data?.totalElements ?? 0) > EXPORT_LIMIT ? t('activity.export.limit', { limit: formatNumber(EXPORT_LIMIT) }) : undefined}
              onClick={() =>
                exporting.mutate(filter, {
                  onSuccess: () => toast.success(t('activity.export.done')),
                  onError: (error) => toast.error(describe(error)),
                })
              }
            >
              {t('activity.export.action')}
            </Button>
          </ToolbarEnd>
        </Toolbar>

        {(service || api) && (
          <div className="flex flex-wrap items-center gap-2">
            {service && (
              <FilterTag
                label={t('activity.filter.serviceTag', { name: names.services.get(service) ?? t('activity.actor.deletedService') })}
                onRemove={() => change({ service: null })}
              />
            )}
            {api && (
              <FilterTag label={t('activity.filter.apiTag', { name: names.apis.get(api) ?? t('activity.actor.deletedApi') })} onRemove={() => change({ api: null })} />
            )}
          </div>
        )}

        {events.isError ? (
          <Card>
            <ErrorState message={describe(events.error)} onRetry={() => void events.refetch()} retrying={events.isFetching} />
          </Card>
        ) : (
          <Card
            flush
            aria-label={t(`activity.table.${tab}`)}
            footer={
              totalPages > 1 ? (
                <>
                  {narrowed && <p className="t-meta">{t('activity.filter.pageScope')}</p>}
                  <Pagination page={page} totalPages={totalPages} onChange={(next) => change({ page: next === 0 ? null : String(next + 1) })} />
                </>
              ) : undefined
            }
          >
            <Table
              label={t(`activity.table.${tab}`)}
              columns={tab === 'calls' ? callColumns : journalColumns}
              rows={rows}
              rowKey={(event) => event.id}
              onRowClick={(event) => change({ entry: event.id })}
              loading={events.isPending}
              skeletonRows={8}
              compact
              empty={
                <EmptyState action={narrowed || outcome !== 'all' ? <Button onClick={() => change({ q: null, service: null, api: null, outcome: null })}>{t('activity.filter.clear')}</Button> : undefined}>
                  {empty}
                </EmptyState>
              }
            />
          </Card>
        )}
      </div>

      <Drawer open={Boolean(entry)} onClose={() => change({ entry: null })} title={entry && isCall(entry) ? t('activity.detail.call') : t('activity.detail.change')} initialFocus="none">
        {entry && <Detail entry={entry} service={serviceName(entry)} api={apiName(entry)} by={actor(entry)} status={status(entry)} />}
      </Drawer>
    </Page>
  );
}

/** One entry, whole: what the row had to cut, and the identifier a caller logged beside its own error. */
function Detail({ entry, service, api, by, status }: { entry: ActivityEvent; service: string; api: string; by: string; status: ReactNode }) {
  const { t, tEnum, formatDateTime, formatDuration, formatNumber } = useI18n();
  const call = isCall(entry);
  const parsed = call ? parseDetail(entry.detail) : { note: entry.detail };

  const request = entry.requestMethod ? (
    <span className="t-code activity-wrap">
      <b>{entry.requestMethod}</b> {entry.requestPath}
    </span>
  ) : null;

  const items: DefinitionItem[] = [
    { term: t('activity.detail.time'), value: <span className="t-num">{formatDateTime(entry.occurredAt)}</span> },
    ...(call
      ? [
          {
            term: t('activity.detail.service'),
            value: service && entry.actorId ? <Link to={paths.service(entry.actorId)} className="link">{service}</Link> : null,
          },
          {
            term: t('activity.detail.api'),
            value: api && entry.providerId ? <Link to={paths.api(entry.providerId)} className="link">{api}</Link> : null,
          },
        ]
      : [
          { term: t('activity.detail.action'), value: tEnum('activity.action', entry.action) },
          { term: t('activity.detail.by'), value: by },
        ]),
    ...(request ? [{ term: t('activity.detail.request'), value: request }] : []),
    { term: t('activity.detail.status'), value: status },
    ...(entry.durationMs !== undefined ? [{ term: t('activity.detail.duration'), value: formatDuration(entry.durationMs) }] : []),
    ...(parsed.cache ? [{ term: t('activity.detail.cache'), value: tEnum('activity.cache', parsed.cache) }] : []),
    ...(parsed.graphql ? [{ term: t('activity.detail.graphql'), value: <span className="t-code activity-wrap">{parsed.graphql}</span> }] : []),
    ...(parsed.attempts ? [{ term: t('activity.detail.attempts'), value: formatNumber(parsed.attempts) }] : []),
    ...(parsed.note ? [{ term: t('activity.detail.note'), value: <span className="activity-wrap">{parsed.note}</span> }] : []),
  ];

  return (
    <div className="stack">
      <DefinitionList items={items} />
      <div className="field">
        <span className="field-label">{t('activity.detail.correlation')}</span>
        <CopyField value={entry.correlationId} copyLabel={t('activity.detail.copyCorrelation')} />
      </div>
    </div>
  );
}
