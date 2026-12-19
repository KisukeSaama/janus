import { useState } from 'react';
import { Plus } from 'lucide-react';

import { useMcpConnections, useRevokeMcpConnection, type McpConnection } from '../../api';
import { paths } from '../../app/routes';
import { Badge, Button, Card, ConfirmDialog, EmptyState, ErrorState, LinkButton, Table, Toolbar, ToolbarEnd, useToast, type Column } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

/** The capabilities this console knows how to name. An unknown one is shown under its own name. */
const CAPABILITIES = ['enroll'] as const;
const isNamed = (name: string): name is (typeof CAPABILITIES)[number] => (CAPABILITIES as readonly string[]).includes(name);

/**
 * The assistants this account let in over MCP, and the one thing to do with each: there is nothing
 * to edit about a delegation, only whether it still stands.
 */
export function AssistantsTab() {
  const { t, formatDate, formatRelative } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const assistants = useMcpConnections();
  const revoke = useRevokeMcpConnection();
  const [leaving, setLeaving] = useState<McpConnection | null>(null);

  const rows = [...(assistants.data ?? [])].sort((a, b) => b.createdAt.localeCompare(a.createdAt));

  const columns: Column<McpConnection>[] = [
    {
      key: 'name',
      header: t('settings.assistants.col.name'),
      cell: (row) => (
        <span className="flex flex-col">
          <span className="t-strong">{row.clientName}</span>
          <span className="t-meta">{t('settings.assistants.approved', { date: formatDate(row.createdAt) })}</span>
        </span>
      ),
    },
    {
      key: 'capabilities',
      header: t('settings.assistants.col.capabilities'),
      cell: (row) =>
        row.capabilities?.length ? (
          <span className="flex flex-wrap gap-1">
            {row.capabilities.map(({ name }) => (
              <Badge key={name}>{isNamed(name) ? t(`settings.assistants.capability.${name}`) : String(name)}</Badge>
            ))}
          </span>
        ) : null,
    },
    {
      key: 'links',
      header: t('settings.assistants.col.links'),
      cell: (row) => (row.urlElicitation ? t('settings.assistants.linksOpen') : t('settings.assistants.linksPass')),
    },
    {
      key: 'used',
      header: t('settings.assistants.col.lastUsed'),
      cell: (row) => (row.lastUsedAt ? formatRelative(row.lastUsedAt) : t('common.state.never')),
    },
    { key: 'expires', header: t('settings.assistants.col.expires'), cell: (row) => <span className="t-num">{formatDate(row.expiresAt)}</span> },
    {
      key: 'actions',
      header: '',
      label: t('common.action.more'),
      actions: true,
      cell: (row) => (
        <Button variant="destructive" aria-label={t('settings.assistants.disconnectName', { name: row.clientName })} onClick={() => setLeaving(row)}>
          {t('settings.assistants.disconnect')}
        </Button>
      ),
    },
  ];

  const connect = (
    <LinkButton to={paths.docsAi} variant="primary" icon={Plus}>
      {t('settings.assistants.connect')}
    </LinkButton>
  );
  const none = assistants.isSuccess && rows.length === 0;

  return (
    <>
      {/* With nothing connected the empty state carries the action: one primary on the screen. */}
      {!none && !assistants.isError && (
        <Toolbar>
          <ToolbarEnd>{connect}</ToolbarEnd>
        </Toolbar>
      )}

      {assistants.isError ? (
        <Card>
          <ErrorState message={describe(assistants.error)} onRetry={() => void assistants.refetch()} retrying={assistants.isFetching} />
        </Card>
      ) : none ? (
        <Card>
          <EmptyState action={connect}>{t('settings.assistants.empty')}</EmptyState>
        </Card>
      ) : (
        <Card flush aria-label={t('settings.assistants.table')}>
          <Table label={t('settings.assistants.table')} columns={columns} rows={rows} rowKey={(row) => row.id} loading={assistants.isPending} skeletonRows={2} />
        </Card>
      )}

      <ConfirmDialog
        open={Boolean(leaving)}
        title={t('settings.assistants.disconnectName', { name: leaving?.clientName ?? '' })}
        confirmLabel={t('settings.assistants.disconnect')}
        destructive
        pending={revoke.isPending}
        error={revoke.isError ? describe(revoke.error) : undefined}
        onCancel={() => {
          revoke.reset();
          setLeaving(null);
        }}
        onConfirm={() =>
          leaving &&
          revoke.mutate(leaving.id, {
            onSuccess: () => {
              toast.success(t('settings.assistants.disconnected', { name: leaving.clientName }));
              setLeaving(null);
            },
          })
        }
      >
        {t('settings.assistants.confirmBody')}
      </ConfirmDialog>
    </>
  );
}
