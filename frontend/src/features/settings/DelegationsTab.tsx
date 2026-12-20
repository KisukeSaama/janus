import { useId, useState, type FormEvent } from 'react';
import { ArrowLeftRight, Plus } from 'lucide-react';

import {
  DELEGATION_LEVELS,
  useActAs,
  useDelegations,
  useGrantDelegation,
  useLeaveDelegation,
  useRevokeDelegation,
  useUpdateDelegation,
  type Delegate,
  type DelegationLevel,
  type Workspace,
} from '../../api';
import { navigate, paths } from '../../app/routes';
import {
  Button,
  Card,
  ConfirmDialog,
  EmptyState,
  ErrorState,
  Field,
  Input,
  Modal,
  Note,
  Select,
  Table,
  Toolbar,
  ToolbarEnd,
  useToast,
  type Column,
} from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

type Panel =
  | { kind: 'closed' }
  | { kind: 'grant' }
  | { kind: 'revoke'; delegate: Delegate }
  | { kind: 'leave'; workspace: Workspace };

/**
 * Delegated access, both ways: the people this account lets act in its workspace, each at a level,
 * and the workspaces other people opened to it. Letting somebody in shares nothing and moves
 * nothing: they switch to this workspace from their own console, and the journal names them for
 * everything they do here.
 */
export function DelegationsTab() {
  const { t, formatDate } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const delegations = useDelegations();
  const update = useUpdateDelegation();
  const revoke = useRevokeDelegation();
  const leave = useLeaveDelegation();
  const actAs = useActAs();
  const [panel, setPanel] = useState<Panel>({ kind: 'closed' });
  const close = () => setPanel({ kind: 'closed' });

  const levelOptions = DELEGATION_LEVELS.map((value) => ({ value, label: t(`common.delegation.${value}`) }));
  const granted = delegations.data?.granted ?? [];
  const received = delegations.data?.received ?? [];

  const grantedColumns: Column<Delegate>[] = [
    {
      key: 'name',
      header: t('settings.delegations.col.person'),
      cell: (row) => (
        <span className="flex flex-col">
          <span className="t-strong">{row.displayName}</span>
          {row.displayName !== row.username && <span className="t-code t-muted">{row.username}</span>}
        </span>
      ),
    },
    {
      key: 'level',
      header: t('settings.delegations.col.level'),
      cell: (row) => (
        <Select
          quiet
          aria-label={t('settings.delegations.levelFor', { name: row.displayName })}
          value={row.level}
          disabled={update.isPending}
          options={levelOptions}
          onChange={(event) =>
            update.mutate(
              { id: row.id, level: event.target.value as DelegationLevel },
              {
                onSuccess: () => toast.success(t('settings.delegations.changed', { name: row.displayName })),
                onError: (error) => toast.error(describe(error)),
              },
            )
          }
        />
      ),
    },
    { key: 'since', header: t('settings.delegations.col.since'), cell: (row) => <span className="t-num">{formatDate(row.createdAt)}</span> },
    {
      key: 'actions',
      header: '',
      label: t('common.action.more'),
      actions: true,
      cell: (row) => (
        <Button variant="destructive" aria-label={t('settings.delegations.revokeName', { name: row.displayName })} onClick={() => setPanel({ kind: 'revoke', delegate: row })}>
          {t('settings.delegations.revoke')}
        </Button>
      ),
    },
  ];

  const receivedColumns: Column<Workspace>[] = [
    {
      key: 'name',
      header: t('settings.delegations.col.workspace'),
      cell: (row) => (
        <span className="flex flex-col">
          <span className="t-strong">{row.displayName}</span>
          {row.displayName !== row.username && <span className="t-code t-muted">{row.username}</span>}
        </span>
      ),
    },
    { key: 'level', header: t('settings.delegations.col.level'), cell: (row) => t(`common.delegation.${row.level}`) },
    {
      key: 'actions',
      header: '',
      label: t('common.action.more'),
      actions: true,
      cell: (row) => (
        <span className="flex gap-2 justify-end">
          <Button
            icon={ArrowLeftRight}
            loading={actAs.isPending && actAs.variables === row.id}
            onClick={() =>
              actAs.mutate(row.id, {
                onSuccess: () => {
                  toast.success(t('common.workspace.switched', { name: row.displayName }));
                  navigate(paths.overview);
                },
                onError: (error) => toast.error(describe(error)),
              })
            }
          >
            {t('settings.delegations.open')}
          </Button>
          <Button variant="destructive" aria-label={t('settings.delegations.leaveName', { name: row.displayName })} onClick={() => setPanel({ kind: 'leave', workspace: row })}>
            {t('settings.delegations.leave')}
          </Button>
        </span>
      ),
    },
  ];

  const add = (
    <Button variant="primary" icon={Plus} onClick={() => setPanel({ kind: 'grant' })}>
      {t('settings.delegations.add')}
    </Button>
  );

  if (delegations.isError) {
    return (
      <Card>
        <ErrorState message={describe(delegations.error)} onRetry={() => void delegations.refetch()} retrying={delegations.isFetching} />
      </Card>
    );
  }

  return (
    <div className="stack">
      <section className="stack" aria-labelledby="delegations-granted">
        <Toolbar>
          <h2 id="delegations-granted" className="t-section">
            {t('settings.delegations.grantedTitle')}
          </h2>
          {granted.length > 0 && <ToolbarEnd>{add}</ToolbarEnd>}
        </Toolbar>
        <p className="t-muted">{t('settings.delegations.grantedLead')}</p>
        {delegations.isSuccess && granted.length === 0 ? (
          <Card>
            <EmptyState action={add}>{t('settings.delegations.grantedEmpty')}</EmptyState>
          </Card>
        ) : (
          <Card flush aria-label={t('settings.delegations.grantedTitle')}>
            <Table
              label={t('settings.delegations.grantedTitle')}
              columns={grantedColumns}
              rows={granted}
              rowKey={(row) => row.id}
              loading={delegations.isPending}
              skeletonRows={2}
            />
          </Card>
        )}
      </section>

      {received.length > 0 && (
        <section className="stack" aria-labelledby="delegations-received">
          <h2 id="delegations-received" className="t-section">
            {t('settings.delegations.receivedTitle')}
          </h2>
          <p className="t-muted">{t('settings.delegations.receivedLead')}</p>
          <Card flush aria-label={t('settings.delegations.receivedTitle')}>
            <Table label={t('settings.delegations.receivedTitle')} columns={receivedColumns} rows={received} rowKey={(row) => row.id} />
          </Card>
        </section>
      )}

      {panel.kind === 'grant' && <GrantDialog onClose={close} levelOptions={levelOptions} />}

      <ConfirmDialog
        open={panel.kind === 'revoke'}
        title={t('settings.delegations.revokeName', { name: panel.kind === 'revoke' ? panel.delegate.displayName : '' })}
        confirmLabel={t('settings.delegations.revoke')}
        destructive
        pending={revoke.isPending}
        error={revoke.isError ? describe(revoke.error) : undefined}
        onCancel={() => {
          revoke.reset();
          close();
        }}
        onConfirm={() =>
          panel.kind === 'revoke' &&
          revoke.mutate(panel.delegate.id, {
            onSuccess: () => {
              toast.success(t('settings.delegations.revoked', { name: panel.delegate.displayName }));
              close();
            },
          })
        }
      >
        {t('settings.delegations.revokeBody')}
      </ConfirmDialog>

      <ConfirmDialog
        open={panel.kind === 'leave'}
        title={t('settings.delegations.leaveName', { name: panel.kind === 'leave' ? panel.workspace.displayName : '' })}
        confirmLabel={t('settings.delegations.leave')}
        destructive
        pending={leave.isPending}
        error={leave.isError ? describe(leave.error) : undefined}
        onCancel={() => {
          leave.reset();
          close();
        }}
        onConfirm={() =>
          panel.kind === 'leave' &&
          leave.mutate(panel.workspace.id, {
            onSuccess: () => {
              toast.success(t('settings.delegations.left', { name: panel.workspace.displayName }));
              close();
            },
          })
        }
      >
        {t('settings.delegations.leaveBody')}
      </ConfirmDialog>
    </div>
  );
}

/** Letting somebody in: their username, and how far they may go. */
function GrantDialog({ onClose, levelOptions }: { onClose: () => void; levelOptions: { value: DelegationLevel; label: string }[] }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const grant = useGrantDelegation();
  const formId = useId();
  const [level, setLevel] = useState<DelegationLevel>('EDITOR');
  const [error, setError] = useState('');

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const username = String(new FormData(event.currentTarget).get('username') ?? '').trim();
    setError('');
    try {
      const delegate = await grant.mutateAsync({ username, level });
      toast.success(t('settings.delegations.granted', { name: delegate.displayName }));
      onClose();
    } catch (caught) {
      setError(describe(caught));
    }
  }

  return (
    <Modal
      open
      onClose={onClose}
      sealed={grant.isPending}
      title={t('settings.delegations.add')}
      footer={
        <>
          <Button onClick={onClose} disabled={grant.isPending}>
            {t('common.action.cancel')}
          </Button>
          <Button variant="primary" type="submit" form={formId} loading={grant.isPending}>
            {t('settings.delegations.grant')}
          </Button>
        </>
      }
    >
      <form id={formId} className="stack" onSubmit={submit}>
        <Field label={t('settings.delegations.username')} help={t('settings.delegations.usernameHelp')}>
          <Input name="username" required autoComplete="off" spellCheck={false} />
        </Field>
        <Field label={t('settings.delegations.col.level')} help={t(`settings.delegations.levelHelp.${level}`)}>
          <Select name="level" value={level} onChange={(event) => setLevel(event.target.value as DelegationLevel)} options={levelOptions} />
        </Field>
        {error && <Note tone="danger">{error}</Note>}
      </form>
    </Modal>
  );
}
