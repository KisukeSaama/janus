import { useMemo, useState } from 'react';
import { Plus } from 'lucide-react';

import { useApplications, useAudit, useCredentials, useGrants, useProviders, useSettings, type Audit } from '../../api';
import { navigate, paths } from '../../app/routes';
import type { PageProps } from '../../app/types';
import { Badge, Card, EmptyState, ErrorState, KpiCard, KpiGrid, LinkButton, Page, PageHeader, Table, type Column } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';
import { deriveTodo, todoLabel, type TodoItem } from '../../lib/todo';

const DAY = 86_400_000;
/** One page of the journal: when the last day fits in it, calls are counted exactly. */
const SAMPLE = 100;

/** A call through the gateway, as opposed to a change somebody made in the console. */
const isCall = (event: Audit) => event.action.startsWith('GATEWAY_');

/**
 * Overview: what exists, what happened in the last day, and the one list of what needs a person.
 * Every row of that list ends on the verb that leads to the exact place it is done.
 */
export function OverviewPage(_props: PageProps) {
  const { t, formatNumber, formatRelative } = useI18n();
  const describe = useErrorMessage();

  const services = useApplications();
  const providers = useProviders();
  const credentials = useCredentials();
  const grants = useGrants();
  const keyRotationDays = useSettings().data?.keyRotationDays ?? 0;

  // Stamped once: a bound that slid on every render would be a new question each time.
  const [since] = useState(() => new Date(Math.floor(Date.now() / 60_000) * 60_000 - DAY).toISOString());
  const day = useAudit(0, SAMPLE, { from: since });
  const succeeded = useAudit(0, 1, { from: since, outcome: 'SUCCESS' });

  const records = [services, providers, credentials, grants];
  const failed = records.find((query) => query.isError);
  const loading = records.some((query) => query.isPending);

  const todo = useMemo(
    () =>
      loading || failed
        ? []
        : deriveTodo({
            services: services.data ?? [],
            providers: providers.data ?? [],
            credentials: credentials.data ?? [],
            grants: grants.data ?? [],
            keyRotationDays,
          }),
    [loading, failed, services.data, providers.data, credentials.data, grants.data, keyRotationDays],
  );

  // The journal mixes calls with changes and can only be narrowed by outcome and time. A day that
  // fits in one page is counted call by call; a busier one is all but entirely calls.
  const traffic = useMemo(() => {
    if (!day.data) return null;
    if (day.data.totalElements <= day.data.content.length) {
      const calls = day.data.content.filter(isCall);
      return { calls: calls.length, failed: calls.filter((event) => event.outcome !== 'SUCCESS').length };
    }
    if (!succeeded.data) return null;
    return { calls: day.data.totalElements, failed: Math.max(0, day.data.totalElements - succeeded.data.totalElements) };
  }, [day.data, succeeded.data]);
  const trafficLoading = !traffic && (day.isPending || succeeded.isPending);

  const empty = !loading && !failed && services.data?.length === 0 && providers.data?.length === 0;
  const connect = (
    <LinkButton to={paths.setup} variant="primary" icon={Plus}>
      {t('overview.connect')}
    </LinkButton>
  );

  if (empty) {
    return (
      <Page>
        <PageHeader title={t('overview.title')} />
        <Card aria-label={t('overview.title')}>
          <EmptyState action={connect}>{t('overview.welcome')}</EmptyState>
        </Card>
      </Page>
    );
  }

  const columns: Column<TodoItem>[] = [
    {
      key: 'what',
      header: t('overview.todo.what'),
      cell: (item) => <Badge tone={item.tone}>{t(todoLabel(item.kind), { when: item.date ? formatRelative(item.date) : '' })}</Badge>,
    },
    {
      key: 'on',
      header: t('overview.todo.on'),
      cell: (item) => (
        <span className="flex items-baseline gap-2">
          <span className="t-strong">{item.objectName}</span>
          <span className="t-meta">{t(item.object === 'api' ? 'overview.todo.api' : 'overview.todo.service')}</span>
        </span>
      ),
    },
    {
      key: 'action',
      header: '',
      label: t('overview.todo.action'),
      actions: true,
      cell: (item) => (
        <LinkButton to={item.to} aria-label={`${t(item.verb)}: ${item.objectName}`}>
          {t(item.verb)}
        </LinkButton>
      ),
    },
  ];

  const figure = (value: number | undefined) => (value === undefined ? '—' : formatNumber(value));

  return (
    <Page>
      <PageHeader title={t('overview.title')} action={connect} />
      <KpiGrid>
        <KpiCard label={t('overview.kpi.services')} value={figure(services.data?.length)} loading={services.isPending} />
        <KpiCard label={t('overview.kpi.apis')} value={figure(providers.data?.length)} loading={providers.isPending} />
        <KpiCard label={t('overview.kpi.calls')} value={figure(traffic?.calls)} loading={trafficLoading} />
        <KpiCard label={t('overview.kpi.failed')} value={figure(traffic?.failed)} loading={trafficLoading} />
      </KpiGrid>
      <Card title={t('overview.todo.title')} count={loading || failed ? undefined : todo.length} flush>
        {failed ? (
          <ErrorState
            message={describe(failed.error)}
            onRetry={() => records.forEach((query) => query.isError && void query.refetch())}
            retrying={records.some((query) => query.isRefetching)}
          />
        ) : !loading && todo.length === 0 ? (
          <p className="t-muted px-4 py-4">{t('overview.todo.empty')}</p>
        ) : (
          <Table
            label={t('overview.todo.title')}
            columns={columns}
            rows={todo}
            rowKey={(item) => item.id}
            onRowClick={(item) => navigate(item.to)}
            loading={loading}
            skeletonRows={3}
          />
        )}
      </Card>
    </Page>
  );
}
