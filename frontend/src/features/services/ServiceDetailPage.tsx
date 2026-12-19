import { useId, useMemo, useState, type FormEvent } from 'react';
import { MoreHorizontal, Pause, Pencil, Play, Plus, RefreshCw, Trash2 } from 'lucide-react';

import {
  useApplications,
  useCredentials,
  useDeleteApplication,
  useGrants,
  usePendingEnrollments,
  useProviders,
  useRotateApplicationKey,
  useSettings,
  useUpdateApplication,
  type Application,
  type ApplicationInput,
  type Grant,
} from '../../api';
import { navigate, paths } from '../../app/routes';
import type { PageProps } from '../../app/types';
import {
  Badge,
  Button,
  Card,
  CodeBlock,
  ConfirmDialog,
  CopyField,
  DefinitionList,
  Disclosure,
  EmptyState,
  ErrorState,
  Field,
  IconButton,
  Input,
  Link,
  LinkButton,
  Menu,
  Modal,
  Note,
  Page,
  PageHeader,
  Section,
  SkeletonLines,
  Table,
  Textarea,
  useToast,
  type Column,
  type MenuItem,
} from '../../components';
import { useI18n } from '../../i18n';
import {
  API_STATE_TONE,
  SERVICE_STATE_TONE,
  accessSummary,
  accessesOfService,
  apiStateLabel,
  awaitsKey,
  buildApis,
  isKeyOld,
  serviceState,
  serviceStateLabel,
} from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';
import { LastCall } from '../activity/parts';
import { RecentCalls } from '../activity/RecentCalls';

import { useAccessActions } from './accessActions';
import { KeyModal, type IssuedKey } from './KeyModal';
import { parseOrigins } from './origins';

type Dialog = 'rename' | 'pause' | 'rotate' | 'delete' | null;

/** Every write restates the whole service: the endpoint replaces the record. */
const inputOf = (service: Application, changes: Partial<ApplicationInput> = {}): ApplicationInput => ({
  name: service.name,
  description: service.description ?? null,
  enabled: service.enabled,
  allowedOrigins: service.allowedOrigins,
  ...changes,
});

/** One service: the APIs it can call, its key, the origins it may call from, what it did lately. */
export function ServiceDetailPage({ id }: PageProps & { id: string }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const services = useApplications();
  const back = { label: t('services.title'), to: paths.services };

  if (services.isError) {
    return (
      <Page>
        <PageHeader title={t('services.detailTitle')} back={back} />
        <Card>
          <ErrorState message={describe(services.error)} onRetry={() => void services.refetch()} retrying={services.isFetching} />
        </Card>
      </Page>
    );
  }
  if (services.isPending) {
    return (
      <Page>
        <PageHeader title={t('services.detailTitle')} back={back} />
        <Card>
          <SkeletonLines lines={4} />
        </Card>
      </Page>
    );
  }
  const service = services.data.find((candidate) => candidate.id === id);
  if (!service) {
    return (
      <Page>
        <PageHeader title={t('services.detailTitle')} back={back} />
        <Card>
          <EmptyState action={<LinkButton to={paths.services}>{t('common.error.notFoundBack')}</LinkButton>}>{t('common.error.notFound')}</EmptyState>
        </Card>
      </Page>
    );
  }
  return <Loaded service={service} />;
}

function Loaded({ service }: { service: Application }) {
  const { t, tc, formatRelative, formatDate } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();

  const grants = useGrants();
  const providers = useProviders();
  const credentials = useCredentials();
  const enrollments = usePendingEnrollments();
  const keyRotationDays = useSettings().data?.keyRotationDays ?? 0;
  const update = useUpdateApplication();
  const rotate = useRotateApplicationKey();
  const remove = useDeleteApplication();
  const access = useAccessActions({ serviceId: service.id });

  const [dialog, setDialog] = useState<Dialog>(null);
  const [dialogError, setDialogError] = useState('');
  const [issued, setIssued] = useState<IssuedKey | null>(null);

  const open = (next: Dialog) => {
    setDialogError('');
    setDialog(next);
  };

  const state = serviceState(service);
  const accesses = useMemo(
    () => accessesOfService(service.id, grants.data ?? []).sort((a, b) => a.providerName.localeCompare(b.providerName)),
    [service.id, grants.data],
  );
  const apis = useMemo(
    () => new Map(buildApis(providers.data ?? [], credentials.data ?? [], grants.data ?? []).map((api) => [api.id, api])),
    [providers.data, credentials.data, grants.data],
  );

  /** The key requests this service has open: one still to approve, or one approved and not collected yet. */
  const requests = (enrollments.data ?? []).filter((request) => request.applicationId === service.id);
  const toApprove = requests.find((request) => request.status === 'pending');
  const approved = !toApprove && requests.some((request) => request.status === 'approved');

  async function run(action: () => Promise<unknown>, done: string) {
    setDialogError('');
    try {
      await action();
      setDialog(null);
      toast.success(done);
    } catch (x) {
      setDialogError(describe(x));
    }
  }

  async function resume() {
    try {
      await update.mutateAsync({
        id: service.id,
        input: inputOf(service, { enabled: true }),
      });
      toast.success(t('services.detail.resumed'));
    } catch (x) {
      toast.error(describe(x));
    }
  }

  const menu: MenuItem[] = [
    {
      id: 'rename',
      label: t('common.action.rename'),
      icon: Pencil,
      onSelect: () => open('rename'),
    },
    service.enabled
      ? {
          id: 'pause',
          label: t('common.action.pause'),
          icon: Pause,
          onSelect: () => open('pause'),
        }
      : {
          id: 'resume',
          label: t('common.action.resume'),
          icon: Play,
          onSelect: () => void resume(),
        },
    {
      id: 'rotate',
      label: t('common.action.rotate'),
      icon: RefreshCw,
      onSelect: () => open('rotate'),
    },
    { separator: true, id: 'sep' },
    {
      id: 'delete',
      label: t('common.action.delete'),
      icon: Trash2,
      danger: true,
      onSelect: () => open('delete'),
    },
  ];

  const columns: Column<Grant>[] = [
    {
      key: 'api',
      header: t('services.apis.api'),
      cell: (grant) => (
        <Link to={paths.api(grant.providerId)} className="link">
          {grant.providerName}
        </Link>
      ),
    },
    {
      key: 'secret',
      header: t('services.apis.secret'),
      cell: (grant) => {
        const api = apis.get(grant.providerId);
        return (
          <span className="flex items-center gap-2">
            {api && <Badge tone={API_STATE_TONE[api.state]}>{t(apiStateLabel(api.state))}</Badge>}
            {!grant.enabled && <Badge>{t('services.apis.accessPaused')}</Badge>}
          </span>
        );
      },
    },
    {
      key: 'limits',
      header: t('services.apis.limits'),
      cell: (grant) => accessSummary(grant, t, tc),
    },
    {
      key: 'lastCall',
      header: t('services.list.lastCall'),
      cell: (grant) => <LastCall at={grant.lastCallAt} />,
    },
    {
      key: 'actions',
      header: '',
      label: t('common.action.more'),
      actions: true,
      cell: (grant) => (
        <Menu
          label={t('services.access.actionsFor', { name: grant.providerName })}
          items={access.items(grant)}
          trigger={(props) => (
            <IconButton
              icon={MoreHorizontal}
              label={t('services.access.actionsFor', {
                name: grant.providerName,
              })}
              {...props}
            />
          )}
        />
      ),
    },
  ];

  const headers = [`X-Janus-Application-Id: ${service.id}`, 'X-Janus-Api-Key: $JANUS_API_KEY'].join('\n');

  return (
    <Page>
      <PageHeader
        title={service.name}
        badge={<Badge tone={SERVICE_STATE_TONE[state]}>{t(serviceStateLabel(state))}</Badge>}
        back={{ label: t('services.title'), to: paths.services }}
        action={
          <Menu
            label={t('services.detail.actions')}
            items={menu}
            trigger={(props) => <IconButton icon={MoreHorizontal} variant="secondary" label={t('services.detail.actions')} {...props} />}
          />
        }
      />

      <Section>
        <Card
          title={t('services.apis.title')}
          count={grants.isSuccess ? accesses.length : undefined}
          flush
          actions={
            <Button variant="primary" icon={Plus} onClick={access.add}>
              {t('services.apis.add')}
            </Button>
          }
        >
          {grants.isError ? (
            <ErrorState message={describe(grants.error)} onRetry={() => void grants.refetch()} retrying={grants.isFetching} />
          ) : (
            <Table
              label={t('services.apis.title')}
              columns={columns}
              rows={accesses}
              rowKey={(grant) => grant.id}
              loading={grants.isPending}
              skeletonRows={2}
              empty={<EmptyState>{t('services.apis.empty')}</EmptyState>}
            />
          )}
        </Card>

        <Card
          title={t('services.key.title')}
          actions={
            <Button icon={RefreshCw} onClick={() => open('rotate')}>
              {t('common.action.rotate')}
            </Button>
          }
        >
          <div className="flex flex-col gap-4">
            {/* Never a code here: the person types the one their service printed, on the approval page. */}
            {toApprove && (
              <Note tone="warning" role="note">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <span>
                    {toApprove.requesterAddress
                      ? t('services.key.pendingFrom', {
                          when: formatRelative(toApprove.requestedAt),
                          address: toApprove.requesterAddress,
                        })
                      : t('services.key.pending', {
                          when: formatRelative(toApprove.requestedAt),
                        })}
                  </span>
                  <LinkButton to={paths.enroll}>{t('common.todo.verb.approveKey')}</LinkButton>
                </div>
              </Note>
            )}
            {approved && <Note role="note">{t('services.key.approved')}</Note>}
            {!toApprove && !approved && awaitsKey(service) && <Note role="note">{t('services.key.awaited')}</Note>}
            <DefinitionList
              items={[
                {
                  term: t('services.key.id'),
                  value: <CopyField value={service.id} copyLabel={t('services.key.copyId')} />,
                },
                // A key nobody holds yet has no age worth stating.
                ...(awaitsKey(service)
                  ? []
                  : [
                      {
                        term: t('services.key.issued'),
                        value: (
                          <span className="flex items-center gap-2">
                            <time dateTime={service.apiKeyRotatedAt} title={formatDate(service.apiKeyRotatedAt)}>
                              {formatRelative(service.apiKeyRotatedAt)}
                            </time>
                            {isKeyOld(service, keyRotationDays) && <Badge tone="warning">{t('services.key.old')}</Badge>}
                          </span>
                        ),
                      },
                    ]),
                {
                  term: t('services.key.lastUsed'),
                  value: <LastCall at={service.lastCallAt} />,
                },
                ...(service.createdVia === 'mcp' || service.enrolledAt
                  ? [
                      {
                        term: t('services.key.collected'),
                        value: service.enrolledAt ? (
                          <time dateTime={service.enrolledAt} title={formatDate(service.enrolledAt)}>
                            {formatRelative(service.enrolledAt)}
                          </time>
                        ) : (
                          <span className="t-muted">{t('common.state.never')}</span>
                        ),
                      },
                    ]
                  : []),
                ...(service.description
                  ? [
                      {
                        term: t('services.field.description'),
                        value: service.description,
                      },
                    ]
                  : []),
              ]}
            />
            <p className="t-meta">
              {t('services.key.selfServe')}{' '}
              <Link to={paths.docs} className="link">
                {t('services.key.selfServeDocs')}
              </Link>
            </p>
            <Disclosure summary={t('services.key.headers')}>
              <CodeBlock code={headers} copyLabel={t('services.key.copyHeaders')} />
            </Disclosure>
          </div>
        </Card>

        <OriginsCard service={service} />

        <RecentCalls
          scope={{ service: service.id }}
          other={{
            header: t('services.apis.api'),
            name: (call) => (call.providerId ? apis.get(call.providerId)?.provider.name : undefined),
            to: (call) => (call.providerId ? paths.api(call.providerId) : undefined),
          }}
        />
      </Section>

      {access.element}

      <RenameModal
        key={dialog === 'rename' ? 'open' : 'closed'}
        open={dialog === 'rename'}
        service={service}
        pending={update.isPending}
        error={dialogError}
        onClose={() => setDialog(null)}
        onSave={(name, description) =>
          void run(
            () =>
              update.mutateAsync({
                id: service.id,
                input: inputOf(service, { name, description }),
              }),
            t('common.state.saved'),
          )
        }
      />
      <ConfirmDialog
        open={dialog === 'pause'}
        title={t('services.detail.pauseTitle', { name: service.name })}
        confirmLabel={t('services.detail.pauseConfirm')}
        destructive
        pending={update.isPending}
        error={dialogError}
        onCancel={() => setDialog(null)}
        onConfirm={() =>
          void run(
            () =>
              update.mutateAsync({
                id: service.id,
                input: inputOf(service, { enabled: false }),
              }),
            t('services.detail.paused'),
          )
        }
      >
        {t('services.detail.pauseBody')}
      </ConfirmDialog>
      <ConfirmDialog
        open={dialog === 'rotate'}
        title={t('services.detail.rotateTitle', { name: service.name })}
        confirmLabel={t('common.action.rotate')}
        destructive
        pending={rotate.isPending}
        error={dialogError}
        onCancel={() => setDialog(null)}
        onConfirm={() =>
          void run(async () => {
            const rotated = await rotate.mutateAsync(service.id);
            setIssued({
              serviceId: service.id,
              serviceName: service.name,
              apiKey: rotated.apiKey,
            });
          }, t('services.detail.rotated'))
        }
      >
        {t('services.detail.rotateBody')}
      </ConfirmDialog>
      <ConfirmDialog
        open={dialog === 'delete'}
        title={t('services.detail.deleteTitle', { name: service.name })}
        confirmLabel={t('services.detail.deleteConfirm')}
        destructive
        pending={remove.isPending}
        error={dialogError}
        onCancel={() => setDialog(null)}
        onConfirm={() =>
          void run(async () => {
            await remove.mutateAsync(service.id);
            navigate(paths.services, { replace: true });
          }, t('services.detail.deleted'))
        }
      >
        {tc('services.detail.deleteBody', accesses.length)}
      </ConfirmDialog>
      <KeyModal issued={issued} onClose={() => setIssued(null)} />
    </Page>
  );
}

/** The browser origins the key may be presented from. Read as a list, edited in place. */
function OriginsCard({ service }: { service: Application }) {
  const { t } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();
  const update = useUpdateApplication();
  const formId = useId();
  const [editing, setEditing] = useState(false);
  const [error, setError] = useState('');

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const allowedOrigins = parseOrigins(String(new FormData(event.currentTarget).get('origins') ?? ''));
    setError('');
    try {
      await update.mutateAsync({
        id: service.id,
        input: inputOf(service, { allowedOrigins }),
      });
      setEditing(false);
      toast.success(t('common.state.saved'));
    } catch (x) {
      setError(describe(x));
    }
  }

  return (
    <Card
      title={t('services.origins.title')}
      actions={
        editing ? (
          <>
            <Button onClick={() => setEditing(false)} disabled={update.isPending}>
              {t('common.action.cancel')}
            </Button>
            <Button type="submit" form={formId} loading={update.isPending}>
              {t('common.action.save')}
            </Button>
          </>
        ) : (
          <Button icon={Pencil} onClick={() => setEditing(true)}>
            {t('common.action.edit')}
          </Button>
        )
      }
    >
      {editing ? (
        <form id={formId} onSubmit={(event) => void submit(event)} className="flex flex-col gap-3">
          <Field label={t('services.field.origins')} help={t('services.field.originsHelp')}>
            <Textarea
              name="origins"
              code
              autoFocus
              spellCheck={false}
              autoComplete="off"
              defaultValue={service.allowedOrigins.join('\n')}
              placeholder="https://app.example.com"
            />
          </Field>
          {error && <Note tone="danger">{error}</Note>}
        </form>
      ) : service.allowedOrigins.length === 0 ? (
        <p className="t-muted">{t('services.origins.any')}</p>
      ) : (
        <ul className="flex flex-col gap-1">
          {service.allowedOrigins.map((origin) => (
            <li key={origin} className="t-code">
              {origin}
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

function RenameModal({
  open,
  service,
  pending,
  error,
  onClose,
  onSave,
}: {
  open: boolean;
  service: Application;
  pending: boolean;
  error: string;
  onClose: () => void;
  onSave: (name: string, description: string | null) => void;
}) {
  const { t } = useI18n();
  const formId = useId();

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const name = String(form.get('name') ?? '').trim();
    if (name) onSave(name, String(form.get('description') ?? '').trim() || null);
  }

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={t('services.detail.renameTitle')}
      sealed={pending}
      footer={
        <>
          <Button onClick={onClose} disabled={pending}>
            {t('common.action.cancel')}
          </Button>
          <Button variant="primary" type="submit" form={formId} loading={pending}>
            {t('common.action.save')}
          </Button>
        </>
      }
    >
      <form id={formId} onSubmit={submit} className="flex flex-col gap-4">
        <Field label={t('services.field.name')}>
          <Input name="name" required autoComplete="off" maxLength={120} defaultValue={service.name} />
        </Field>
        <Field label={t('services.field.description')} optional>
          <Input name="description" autoComplete="off" maxLength={500} defaultValue={service.description ?? ''} />
        </Field>
        {error && <Note tone="danger">{error}</Note>}
      </form>
    </Modal>
  );
}
