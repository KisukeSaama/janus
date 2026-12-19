import { useEffect, useMemo, useState, type ReactNode } from 'react';
import { Download } from 'lucide-react';

import { AUDIT_QUERY_MAX, useApplications, useAudit, useAuditExport, useProviders, type Audit, type AuditFilter } from '../../api';
import { navigate, paths, useSearchParams } from '../../app/routes';
import type { PageProps } from '../../app/types';
import {
  Button,
  Card,
  CopyField,
  DefinitionList,
  Drawer,
  EmptyState,
  ErrorState,
  Field,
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

import { DEFAULT_PERIOD, isCall, OUTCOMES, parseDetail, periodStart, PERIODS, type Outcome, type Period } from './events';
import { EventTime, Outcome as OutcomeBadge, RequestLine } from './parts';

export const PAGE_SIZE = 50;
/** What one export carries, the ceiling the server enforces. */
const EXPORT_LIMIT = 10_000;
/** How long the search waits after the last key before it asks the server. */
const SEARCH_DELAY = 300;

type Tab = 'calls' | 'journal';

/**
 * What went through the gateway, and who changed what. Every filter is in the address and applied
 * by the server, so a narrowed view is a link, and what a page shows is what the whole journal
 * holds: the service and API pages lead here with `?service=` and `?api=`.
 */
export function ActivityPage(_props: PageProps) {
  const { t, tEnum, formatDuration, formatNumber } = useI18n();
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
    const next = new URLSearchParams(window.location.search);
    if (!('page' in changes) && !('entry' in changes)) next.delete('page');
    for (const [name, value] of Object.entries(changes)) {
      if (value) next.set(name, value);
      else next.delete(name);
    }
    navigate(paths.activity(Object.fromEntries(next)), { replace: true });
  }

  // What is typed reaches the address, and the server, once the typing pauses. The address stays
  // the truth: when it changes from elsewhere (a link, "Clear filters"), the field follows it.
  const [typed, setTyped] = useState(query);
  const [followed, setFollowed] = useState(query);
  if (followed !== query) {
    setFollowed(query);
    setTyped(query);
  }
  useEffect(() => {
    if (typed === query) return;
    const timer = window.setTimeout(() => change({ q: typed.trim() ? typed : null }), SEARCH_DELAY);
    return () => window.clearTimeout(timer);
    // `change` reads the address when it runs; only what was typed restarts the wait.
  }, [typed, query]);

  // Stamped when the period is chosen, not on every render: a bound that slides would renumber the
  // pages under the reader.
  const from = useMemo(() => periodStart(period), [period]);
  const filter: AuditFilter = {
    kind: tab === 'calls' ? 'gateway' : 'admin',
    outcome: outcome === 'all' ? undefined : outcome,
    applicationId: service || undefined,
    providerId: api || undefined,
    q: query.trim() || undefined,
    from,
  };

  const events = useAudit(page, PAGE_SIZE, filter);
  const exporting = useAuditExport();
  const services = useApplications();
  const providers = useProviders();

  const serviceNames = useMemo(() => new Map((services.data ?? []).map((s) => [s.id, s.name])), [services.data]);
  const apiNames = useMemo(() => new Map((providers.data ?? []).map((p) => [p.id, p.name])), [providers.data]);

  const rows = events.data?.content ?? [];
  const totalPages = events.data?.totalPages ?? 0;
  const total = events.data?.totalElements ?? 0;
  const narrowed = Boolean(query.trim() || service || api || outcome !== 'all');
  const entry = selected ? rows.find((event) => event.id === selected) : undefined;

  const serviceName = (event: Audit) => (event.actorId ? (serviceNames.get(event.actorId) ?? (services.isSuccess ? t('activity.actor.deletedService') : '')) : '');
  const apiName = (event: Audit) => (event.providerId ? (apiNames.get(event.providerId) ?? (providers.isSuccess ? t('activity.actor.deletedApi') : '')) : '');
  const actor = (event: Audit) =>
    event.actorType === 'SYSTEM' ? t('activity.actor.system') : event.actorType === 'APPLICATION' ? serviceName(event) : (event.actorLabel ?? '');

  /** The service or the API of an entry, as the link to its page while it still exists. */
  const serviceLink = (event: Audit) => {
    const name = serviceName(event);
    return name && event.actorId && serviceNames.has(event.actorId) ? (
      <Link to={paths.service(event.actorId)} className="link">
        {name}
      </Link>
    ) : (
      name
    );
  };
  const apiLink = (event: Audit) => {
    const name = apiName(event);
    return name && event.providerId && apiNames.has(event.providerId) ? (
      <Link to={paths.api(event.providerId)} className="link">
        {name}
      </Link>
    ) : (
      name
    );
  };

  const time = (event: Audit) => <EventTime at={event.occurredAt} />;
  const status = (event: Audit) => <OutcomeBadge event={event} />;

  const callColumns: Column<Audit>[] = [
    { key: 'time', header: t('activity.col.time'), cell: time },
    { key: 'service', header: t('activity.col.service'), cell: serviceLink },
    { key: 'api', header: t('activity.col.api'), cell: apiLink },
    { key: 'request', header: t('activity.col.request'), cell: (event) => (event.requestMethod ? <RequestLine event={event} /> : null) },
    { key: 'status', header: t('activity.col.status'), cell: status },
    {
      key: 'duration',
      header: t('activity.col.duration'),
      numeric: true,
      // A call recorded before durations were measured has none: the cell is a dash.
      cell: (event) => (event.durationMs == null ? null : formatDuration(event.durationMs)),
    },
  ];

  const journalColumns: Column<Audit>[] = [
    { key: 'time', header: t('activity.col.time'), cell: time },
    { key: 'action', header: t('activity.col.action'), cell: (event) => <span className="t-strong">{tEnum('activity.action', event.action)}</span> },
    { key: 'by', header: t('activity.col.by'), cell: actor },
    { key: 'detail', header: t('activity.col.detail'), cell: (event) => (event.detail ? <span className="activity-clip">{event.detail}</span> : null) },
    { key: 'outcome', header: t('activity.col.outcome'), cell: status },
  ];

  const options = (names: Map<string, string>) => [...names].map(([value, label]) => ({ value, label })).sort((a, b) => a.label.localeCompare(b.label));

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
          <SearchInput value={typed} onChange={(value) => setTyped(value.slice(0, AUDIT_QUERY_MAX))} label={t('activity.search.label')} placeholder={t(`activity.search.${tab}`)} />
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
                options={options(serviceNames)}
                value={serviceNames.has(service) ? service : ''}
                onChange={(event) => change({ service: event.target.value })}
              />
              <Select
                quiet
                aria-label={t('activity.filter.api')}
                placeholder={t('activity.filter.allApis')}
                options={options(apiNames)}
                value={apiNames.has(api) ? api : ''}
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
              disabled={rows.length === 0}
              title={total > EXPORT_LIMIT ? t('activity.export.limit', { limit: formatNumber(EXPORT_LIMIT) }) : undefined}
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
                label={t('activity.filter.serviceTag', { name: serviceNames.get(service) ?? t('activity.actor.deletedService') })}
                onRemove={() => change({ service: null })}
              />
            )}
            {api && <FilterTag label={t('activity.filter.apiTag', { name: apiNames.get(api) ?? t('activity.actor.deletedApi') })} onRemove={() => change({ api: null })} />}
          </div>
        )}

        {events.isError ? (
          <Card>
            <ErrorState message={describe(events.error)} onRetry={() => void events.refetch()} retrying={events.isFetching} />
          </Card>
        ) : (
          <Card flush aria-label={t(`activity.table.${tab}`)}>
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
                <EmptyState action={narrowed ? <Button onClick={() => change({ q: null, service: null, api: null, outcome: null })}>{t('activity.filter.clear')}</Button> : undefined}>
                  {narrowed ? t('activity.empty.filtered') : t(`activity.empty.${tab}`)}
                </EmptyState>
              }
            />
          </Card>
        )}
        <Pagination page={page} totalPages={totalPages} total={total} onChange={(next) => change({ page: next === 0 ? null : String(next + 1) })} />
      </div>

      <Drawer open={Boolean(entry)} onClose={() => change({ entry: null })} title={entry && isCall(entry) ? t('activity.detail.call') : t('activity.detail.change')} initialFocus="none">
        {entry && <Detail entry={entry} service={serviceLink(entry)} api={apiLink(entry)} by={actor(entry)} />}
      </Drawer>
    </Page>
  );
}

/** One entry, whole: what the row had to cut, and the identifier a caller logged beside its own error. */
function Detail({ entry, service, api, by }: { entry: Audit; service: ReactNode; api: ReactNode; by: string }) {
  const { t, tEnum, formatDuration, formatNumber } = useI18n();
  const call = isCall(entry);
  const parsed = call ? parseDetail(entry.detail) : { note: entry.detail };

  const items: DefinitionItem[] = [
    { term: t('activity.col.time'), value: <EventTime at={entry.occurredAt} /> },
    ...(call
      ? [
          { term: t('activity.col.service'), value: service },
          { term: t('activity.col.api'), value: api },
        ]
      : [
          { term: t('activity.col.action'), value: tEnum('activity.action', entry.action) },
          { term: t('activity.col.by'), value: by },
        ]),
    ...(entry.requestMethod ? [{ term: t('activity.col.request'), value: <RequestLine event={entry} whole /> }] : []),
    { term: call ? t('activity.col.status') : t('activity.col.outcome'), value: <OutcomeBadge event={entry} /> },
    ...(call ? [{ term: t('activity.col.duration'), value: entry.durationMs == null ? null : formatDuration(entry.durationMs) }] : []),
    ...(parsed.cache ? [{ term: t('activity.detail.cache'), value: tEnum('activity.cache', parsed.cache) }] : []),
    ...(parsed.graphql ? [{ term: t('activity.detail.graphql'), value: <span className="t-code activity-wrap">{parsed.graphql}</span> }] : []),
    ...(parsed.attempts ? [{ term: t('activity.detail.attempts'), value: formatNumber(parsed.attempts) }] : []),
    ...(parsed.note ? [{ term: t('activity.col.detail'), value: <span className="activity-wrap">{parsed.note}</span> }] : []),
  ];

  return (
    <div className="stack">
      <DefinitionList items={items} />
      <Field readOnly label={t('activity.detail.correlation')}>
        <CopyField value={entry.correlationId} copyLabel={t('activity.detail.copyCorrelation')} />
      </Field>
    </div>
  );
}
