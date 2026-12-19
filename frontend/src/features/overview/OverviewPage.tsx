import { useMemo, useState } from 'react';
import { Plus } from 'lucide-react';

import { useApplications, useAuditSummary, useCredentials, useGrants, usePendingEnrollments, useProviders, useSettings } from '../../api';
import { navigate, paths } from '../../app/routes';
import type { PageProps } from '../../app/types';
import { Badge, Card, EmptyState, ErrorState, KpiCard, KpiGrid, Link, LinkButton, Page, PageHeader, Table, type Column } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';
import { deriveTodo, todoLabel, type TodoItem } from '../../lib/todo';

const DAY = 86_400_000;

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
  const traffic = useAuditSummary(since);
  // A key request lapses in minutes: the list is asked for on its own, and its absence blocks nothing.
  const enrollments = usePendingEnrollments();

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
            enrollments: enrollments.data ?? [],
          }),
    [loading, failed, services.data, providers.data, credentials.data, grants.data, keyRotationDays, enrollments.data],
  );

  const empty = !loading && !failed && services.data?.length === 0 && providers.data?.length === 0;
  const connect = (
    <LinkButton to={paths.setup} variant="primary" icon={Plus}>
      {t('common.action.connect')}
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
          <Link to={item.object === 'api' ? paths.api(item.objectId) : paths.service(item.objectId)} className="link">
            {item.objectName}
          </Link>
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
        <KpiCard label={t('overview.kpi.calls')} value={figure(traffic.data?.calls)} loading={traffic.isPending} />
        <KpiCard label={t('overview.kpi.failed')} value={figure(traffic.data?.failed)} loading={traffic.isPending} />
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
