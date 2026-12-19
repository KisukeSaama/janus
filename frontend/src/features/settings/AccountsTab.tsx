import { useId, useState, type FormEvent } from 'react';
import { ArrowRightLeft, MoreHorizontal, Pencil, Plus, Trash2 } from 'lucide-react';

import {
  useAccounts,
  useCreateAccount,
  useDeleteAccount,
  useTransferRecords,
  useUpdateAccount,
  type Account,
  type AccountInput,
  type AccountRole,
  type Identity,
} from '../../api';
import {
  Badge,
  Button,
  Card,
  Checkbox,
  ConfirmDialog,
  Drawer,
  EmptyState,
  ErrorState,
  Field,
  IconButton,
  Input,
  Menu,
  Modal,
  Note,
  Pagination,
  SearchInput,
  SecretField,
  Select,
  Table,
  Toolbar,
  ToolbarEnd,
  useToast,
  type Column,
  type MenuItem,
} from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

const PAGE_SIZE = 20;

type Panel = { kind: 'closed' } | { kind: 'new' } | { kind: 'edit' | 'delete' | 'transfer'; account: Account };

/**
 * Who may sign in. An administrator decides who exists, not what they hold: nothing here shows
 * anybody's services, APIs or secrets.
 */
export function AccountsTab({ identity }: { identity: Identity }) {
  const { t, formatDate } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();

  const accounts = useAccounts();
  const remove = useDeleteAccount();

  const [panel, setPanel] = useState<Panel>({ kind: 'closed' });
  const [query, setQuery] = useState('');
  const [page, setPage] = useState(0);
  const close = () => setPanel({ kind: 'closed' });

  const superAdmin = identity.role === 'SUPER_ADMIN';
  /** Whether the signed-in person may act on this row at all: the rule the server enforces. */
  const manageable = (account: Account) => account.id === identity.id || superAdmin || account.role === 'USER';

  const all = accounts.data ?? [];
  const needle = query.trim().toLowerCase();
  const found = needle
    ? all.filter((account) => [account.displayName, account.username, account.email].some((value) => value.toLowerCase().includes(needle)))
    : all;
  const totalPages = Math.ceil(found.length / PAGE_SIZE);
  const current = Math.min(page, Math.max(0, totalPages - 1));
  const rows = found.slice(current * PAGE_SIZE, (current + 1) * PAGE_SIZE);

  function actions(account: Account): MenuItem[] {
    return [
      { id: 'edit', label: t('settings.accounts.edit'), icon: Pencil, onSelect: () => setPanel({ kind: 'edit', account }) },
      // Moving one account's records to another is the one thing the separation otherwise forbids.
      ...(superAdmin && all.length > 1
        ? [{ id: 'transfer', label: t('settings.accounts.transfer'), icon: ArrowRightLeft, onSelect: () => setPanel({ kind: 'transfer', account }) }]
        : []),
      ...(account.id !== identity.id
        ? [
            { separator: true as const, id: 'separator' },
            { id: 'delete', label: t('settings.accounts.delete'), icon: Trash2, danger: true, onSelect: () => setPanel({ kind: 'delete', account }) },
          ]
        : []),
    ];
  }

  const columns: Column<Account>[] = [
    {
      key: 'name',
      header: t('settings.accounts.col.name'),
      cell: (account) => (
        <span className="flex flex-col">
          <span className="t-strong flex items-center gap-2">
            {account.displayName}
            {account.id === identity.id && <Badge>{t('settings.accounts.you')}</Badge>}
          </span>
          {/* A display name that repeats the username names nobody twice. */}
          {account.displayName !== account.username && <span className="t-code t-muted">{account.username}</span>}
        </span>
      ),
    },
    { key: 'email', header: t('settings.accounts.col.email'), cell: (account) => account.email },
    { key: 'role', header: t('settings.accounts.col.role'), cell: (account) => t(`common.role.${account.role}`) },
    {
      key: 'seen',
      header: t('settings.accounts.col.lastSignIn'),
      cell: (account) => (account.lastSignedInAt ? <span className="t-num">{formatDate(account.lastSignedInAt)}</span> : t('common.state.never')),
    },
    {
      key: 'state',
      header: t('settings.accounts.col.state'),
      cell: (account) =>
        account.enabled ? <Badge tone="success">{t('settings.accounts.state.active')}</Badge> : <Badge>{t('settings.accounts.state.disabled')}</Badge>,
    },
    {
      key: 'actions',
      header: '',
      label: t('common.action.more'),
      actions: true,
      cell: (account) =>
        manageable(account) ? (
          <Menu
            label={t('settings.accounts.actionsFor', { name: account.displayName })}
            trigger={(props) => <IconButton icon={MoreHorizontal} label={t('settings.accounts.actionsFor', { name: account.displayName })} {...props} />}
            items={actions(account)}
          />
        ) : (
          // Peers hold no power over each other; saying so beats a button that fails.
          <span className="t-meta">{t('settings.accounts.notYours')}</span>
        ),
    },
  ];

  const newButton = (
    <Button variant="primary" icon={Plus} onClick={() => setPanel({ kind: 'new' })}>
      {t('settings.accounts.new')}
    </Button>
  );

  const target = panel.kind === 'delete' || panel.kind === 'transfer' || panel.kind === 'edit' ? panel.account : null;

  return (
    <>
      <Toolbar>
        <SearchInput
          value={query}
          onChange={(value) => {
            setQuery(value);
            setPage(0);
          }}
          label={t('settings.accounts.search')}
          placeholder={t('settings.accounts.searchPlaceholder')}
        />
        <ToolbarEnd>{newButton}</ToolbarEnd>
      </Toolbar>

      {accounts.isError ? (
        <Card>
          <ErrorState message={describe(accounts.error)} onRetry={() => void accounts.refetch()} retrying={accounts.isFetching} />
        </Card>
      ) : (
        <Card
          flush
          aria-label={t('settings.accounts.table')}
          footer={totalPages > 1 ? <Pagination page={current} totalPages={totalPages} total={found.length} onChange={setPage} /> : undefined}
        >
          <Table
            label={t('settings.accounts.table')}
            columns={columns}
            rows={rows}
            rowKey={(account) => account.id}
            onRowClick={(account) => manageable(account) && setPanel({ kind: 'edit', account })}
            loading={accounts.isPending}
            empty={<EmptyState>{needle ? t('common.state.noResults') : t('settings.accounts.empty')}</EmptyState>}
          />
        </Card>
      )}

      <Drawer
        open={panel.kind === 'new' || panel.kind === 'edit'}
        onClose={close}
        title={panel.kind === 'edit' ? t('settings.accounts.form.editTitle', { name: panel.account.displayName }) : t('settings.accounts.form.newTitle')}
      >
        {(panel.kind === 'new' || panel.kind === 'edit') && (
          <AccountForm key={panel.kind === 'edit' ? panel.account.id : 'new'} identity={identity} editing={panel.kind === 'edit' ? panel.account : null} onDone={close} />
        )}
      </Drawer>

      <ConfirmDialog
        open={panel.kind === 'delete'}
        title={t('settings.accounts.remove.title', { name: target?.displayName ?? '' })}
        confirmLabel={t('settings.accounts.remove.confirm')}
        destructive
        pending={remove.isPending}
        error={remove.isError ? describe(remove.error) : undefined}
        onCancel={() => {
          remove.reset();
          close();
        }}
        onConfirm={() =>
          target &&
          remove.mutate(target.id, {
            onSuccess: () => {
              toast.success(t('settings.accounts.deleted'));
              close();
            },
          })
        }
      >
        {t('settings.accounts.remove.body')}
      </ConfirmDialog>

      {panel.kind === 'transfer' && <TransferDialog from={panel.account} accounts={all} onClose={close} />}
    </>
  );
}

/**
 * One form for a new account and for an existing one. Both passwords are read from the form on
 * submit and never held in state: see `SecretField`.
 */
function AccountForm({ identity, editing, onDone }: { identity: Identity; editing: Account | null; onDone: () => void }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const create = useCreateAccount();
  const update = useUpdateAccount();
  const formId = useId();
  const [error, setError] = useState('');

  const superAdmin = identity.role === 'SUPER_ADMIN';
  const own = editing?.id === identity.id;
  const pending = create.isPending || update.isPending;
  // Only a super administrator appoints another one.
  const roles: AccountRole[] = superAdmin ? ['USER', 'ADMIN', 'SUPER_ADMIN'] : ['USER', 'ADMIN'];

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const password = String(form.get('password') ?? '');
    const currentPassword = String(form.get('currentPassword') ?? '');
    const input: AccountInput = {
      // Set once, at creation: it names this person on every journal entry already written.
      username: editing ? editing.username : String(form.get('username') ?? '').trim(),
      displayName: String(form.get('displayName') ?? '').trim(),
      email: String(form.get('email') ?? '').trim(),
      role: String(form.get('role') ?? 'USER') as AccountRole,
      // Blank on an edit means "leave the current password alone".
      password: password === '' ? null : password,
      // Asked for only when somebody changes their own, the one case where the session is not proof enough.
      currentPassword: currentPassword === '' ? null : currentPassword,
      enabled: form.get('enabled') === 'on',
    };
    setError('');
    try {
      if (editing) await update.mutateAsync({ id: editing.id, input });
      else await create.mutateAsync(input);
      toast.success(t(editing ? 'settings.accounts.saved' : 'settings.accounts.created'));
      onDone();
    } catch (caught) {
      setError(describe(caught));
    }
  }

  return (
    <form id={formId} className="stack" onSubmit={submit}>
      <Field label={t('settings.accounts.form.username')} help={editing ? undefined : t('settings.accounts.form.usernameHelp')}>
        <Input name="username" code required minLength={6} maxLength={60} autoComplete="off" defaultValue={editing?.username} disabled={Boolean(editing)} />
      </Field>
      <Field label={t('settings.accounts.form.displayName')}>
        <Input name="displayName" required autoComplete="off" defaultValue={editing?.displayName} />
      </Field>
      <Field label={t('settings.accounts.form.email')} help={t('settings.accounts.form.emailHelp')}>
        <Input name="email" type="email" required autoComplete="off" defaultValue={editing?.email} />
      </Field>
      <Field label={t('settings.accounts.form.role')} help={superAdmin ? undefined : t('settings.accounts.form.roleHelp')}>
        <Select name="role" defaultValue={editing?.role ?? 'USER'} options={roles.map((role) => ({ value: role, label: t(`common.role.${role}`) }))} />
      </Field>
      {own && (
        <SecretField
          label={t('settings.accounts.form.currentPassword')}
          help={t('settings.accounts.form.currentPasswordHelp')}
          name="currentPassword"
          kind="password"
          autoComplete="current-password"
        />
      )}
      <SecretField
        label={editing ? t('settings.accounts.form.newPassword') : t('settings.accounts.form.password')}
        help={editing ? t('settings.accounts.form.newPasswordHelp') : t('settings.accounts.form.passwordHelp')}
        optional={Boolean(editing)}
        name="password"
        kind="password"
        required={!editing}
        autoComplete="new-password"
      />
      <Checkbox name="enabled" label={t('settings.accounts.form.active')} help={t('settings.accounts.form.activeHelp')} defaultChecked={editing ? editing.enabled : true} />
      {error && (
        <Note tone="danger" role="alert">
          {error}
        </Note>
      )}
      <div className="flex justify-end gap-2">
        <Button onClick={onDone} disabled={pending}>
          {t('common.action.cancel')}
        </Button>
        <Button type="submit" variant="primary" loading={pending}>
          {editing ? t('common.action.save') : t('settings.accounts.form.create')}
        </Button>
      </div>
    </form>
  );
}

/** Hands everything one account holds to another, so the first can be deleted. A super administrator's alone. */
function TransferDialog({ from, accounts, onClose }: { from: Account; accounts: Account[]; onClose: () => void }) {
  const { t, tc } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const transfer = useTransferRecords();
  const [to, setTo] = useState('');

  const others = accounts.filter((account) => account.id !== from.id).sort((a, b) => a.displayName.localeCompare(b.displayName));

  return (
    <Modal
      open
      onClose={onClose}
      title={t('settings.accounts.move.title', { name: from.displayName })}
      sealed={transfer.isPending}
      footer={
        <>
          <Button onClick={onClose} disabled={transfer.isPending}>
            {t('common.action.cancel')}
          </Button>
          <Button
            variant="primary"
            disabled={!to}
            loading={transfer.isPending}
            onClick={() =>
              transfer.mutate(
                { from: from.id, to },
                {
                  onSuccess: (moved) => {
                    toast.success(
                      t('settings.accounts.move.done', {
                        services: tc('settings.accounts.move.services', moved?.services ?? 0),
                        apis: tc('settings.accounts.move.apis', moved?.apis ?? 0),
                      }),
                    );
                    onClose();
                  },
                },
              )
            }
          >
            {t('settings.accounts.move.confirm')}
          </Button>
        </>
      }
    >
      <div className="stack">
        <p className="t-muted">{t('settings.accounts.move.body')}</p>
        <Field label={t('settings.accounts.move.to')}>
          <Select
            value={to}
            onChange={(event) => setTo(event.target.value)}
            placeholder={t('settings.accounts.move.choose')}
            options={others.map((account) => ({ value: account.id, label: `${account.displayName} (${account.username})` }))}
          />
        </Field>
        {transfer.isError && (
          <Note tone="danger" role="alert">
            {describe(transfer.error)}
          </Note>
        )}
      </div>
    </Modal>
  );
}
