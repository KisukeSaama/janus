import { useId, useMemo, useState, type FormEvent } from 'react';
import { Plus } from 'lucide-react';

import { useApplications, useCreateApplication, useGrants, useSettings, type Application } from '../../api';
import { navigate, paths } from '../../app/routes';
import type { PageProps } from '../../app/types';
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  Field,
  Input,
  LinkButton,
  Modal,
  Note,
  Page,
  PageHeader,
  Pagination,
  SearchInput,
  Table,
  Textarea,
  Toolbar,
  ToolbarEnd,
  useToast,
  type Column,
} from '../../components';
import { useI18n } from '../../i18n';
import { SERVICE_STATE_TONE, awaitsKey, isKeyOld, serviceState, serviceStateLabel } from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';

import { LastCall } from '../activity/parts';

import { KeyModal, type IssuedKey } from './KeyModal';
import { parseOrigins } from './origins';

const PAGE_SIZE = 25;

/** Services: who may call the gateway, how many APIs each reaches, and how old its key is. */
export function ServicesPage(_props: PageProps) {
  const { t, formatNumber, formatRelative, formatDate } = useI18n();
  const describe = useErrorMessage();
  const services = useApplications();
  const grants = useGrants();
  const keyRotationDays = useSettings().data?.keyRotationDays ?? 0;

  const [query, setQuery] = useState('');
  const [page, setPage] = useState(0);
  const [creating, setCreating] = useState(false);
  const [issued, setIssued] = useState<IssuedKey | null>(null);

  const apiCount = useMemo(() => {
    const count = new Map<string, number>();
    for (const grant of grants.data ?? []) count.set(grant.applicationId, (count.get(grant.applicationId) ?? 0) + 1);
    return count;
  }, [grants.data]);

  const all = useMemo(() => [...(services.data ?? [])].sort((a, b) => a.name.localeCompare(b.name)), [services.data]);
  const needle = query.trim().toLowerCase();
  const matching = needle
    ? all.filter((service) => [service.name, service.description ?? '', service.id].some((value) => value.toLowerCase().includes(needle)))
    : all;
  const totalPages = Math.ceil(matching.length / PAGE_SIZE);
  const current = Math.min(page, Math.max(totalPages - 1, 0));
  const rows = matching.slice(current * PAGE_SIZE, (current + 1) * PAGE_SIZE);

  const columns: Column<Application>[] = [
    {
      key: 'name',
      header: t('services.list.name'),
      cell: (service) => (
        <span className="flex items-center gap-2">
          <span className="t-strong">{service.name}</span>
          {service.createdVia === 'mcp' && <span className="t-meta">{t('services.list.byAssistant')}</span>}
        </span>
      ),
    },
    {
      key: 'state',
      header: t('services.list.state'),
      cell: (service) => {
        const state = serviceState(service);
        return <Badge tone={SERVICE_STATE_TONE[state]}>{t(serviceStateLabel(state))}</Badge>;
      },
    },
    { key: 'apis', header: t('services.list.apis'), numeric: true, cell: (service) => formatNumber(apiCount.get(service.id) ?? 0) },
    { key: 'lastCall', header: t('services.list.lastCall'), cell: (service) => <LastCall at={service.lastCallAt} /> },
    {
      key: 'key',
      header: t('services.list.keyAge'),
      cell: (service) =>
        awaitsKey(service) ? (
          <Badge tone="warning">{t('services.key.notCollected')}</Badge>
        ) : (
          <span className="flex items-center gap-2">
            <time dateTime={service.apiKeyRotatedAt} title={formatDate(service.apiKeyRotatedAt)}>
              {formatRelative(service.apiKeyRotatedAt)}
            </time>
            {isKeyOld(service, keyRotationDays) && <Badge tone="warning">{t('services.key.old')}</Badge>}
          </span>
        ),
    },
  ];

  const newButton = (primary: boolean) => (
    <Button variant={primary ? 'primary' : 'secondary'} icon={Plus} onClick={() => setCreating(true)}>
      {t('services.list.new')}
    </Button>
  );

  const empty = services.isSuccess && all.length === 0;

  return (
    <Page>
      <PageHeader title={t('services.title')} />
      {services.isError ? (
        <Card>
          <ErrorState message={describe(services.error)} onRetry={() => void services.refetch()} retrying={services.isFetching} />
        </Card>
      ) : empty ? (
        <Card>
          {/* The setup flow is the short way: it gives the service an API to call in the same go. */}
          <EmptyState
            action={
              <div className="flex flex-wrap gap-2">
                <LinkButton to={paths.setup} variant="primary">
                  {t('common.action.connect')}
                </LinkButton>
                {newButton(false)}
              </div>
            }
          >
            {t('services.list.empty')}
          </EmptyState>
        </Card>
      ) : (
        <>
          <Toolbar>
            <SearchInput
              value={query}
              onChange={(value) => {
                setQuery(value);
                setPage(0);
              }}
              label={t('services.list.search')}
              placeholder={t('services.list.searchPlaceholder')}
            />
            <ToolbarEnd>{newButton(true)}</ToolbarEnd>
          </Toolbar>
          <Card flush>
            <Table
              label={t('services.title')}
              columns={columns}
              rows={rows}
              rowKey={(service) => service.id}
              onRowClick={(service) => navigate(paths.service(service.id))}
              loading={services.isPending}
              empty={<EmptyState>{t('common.state.noResults')}</EmptyState>}
            />
          </Card>
          <Pagination page={current} totalPages={totalPages} total={matching.length} onChange={setPage} />
        </>
      )}

      <NewServiceModal
        open={creating}
        onClose={() => setCreating(false)}
        onCreated={(key) => {
          setCreating(false);
          setIssued(key);
        }}
      />
      <KeyModal
        issued={issued}
        onClose={() => {
          // The next thing to do with a new service is to say what it may call, on its own page.
          const id = issued?.serviceId;
          setIssued(null);
          if (id) navigate(paths.service(id));
        }}
      />
    </Page>
  );
}

function NewServiceModal({ open, onClose, onCreated }: { open: boolean; onClose: () => void; onCreated: (key: IssuedKey) => void }) {
  const { t } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();
  const create = useCreateApplication();
  const formId = useId();
  const [error, setError] = useState('');

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    const name = String(form.get('name') ?? '').trim();
    if (!name) return;
    setError('');
    try {
      const issued = await create.mutateAsync({
        name,
        description: null,
        enabled: true,
        allowedOrigins: parseOrigins(String(form.get('origins') ?? '')),
      });
      toast.success(t('services.list.created'));
      onCreated({ serviceId: issued.application.id, serviceName: issued.application.name, apiKey: issued.apiKey });
    } catch (x) {
      setError(describe(x));
    }
  }

  return (
    <Modal
      open={open}
      onClose={() => {
        setError('');
        onClose();
      }}
      title={t('services.new.title')}
      sealed={create.isPending}
      footer={
        <>
          <Button onClick={onClose} disabled={create.isPending}>
            {t('common.action.cancel')}
          </Button>
          <Button variant="primary" type="submit" form={formId} loading={create.isPending}>
            {t('services.new.submit')}
          </Button>
        </>
      }
    >
      <form id={formId} onSubmit={(event) => void submit(event)} className="flex flex-col gap-4">
        <Field label={t('services.field.name')}>
          <Input name="name" required autoComplete="off" maxLength={120} placeholder="orders-api" />
        </Field>
        <Field label={t('services.field.origins')} optional help={t('services.field.originsHelp')}>
          <Textarea name="origins" code spellCheck={false} autoComplete="off" placeholder="https://app.example.com" />
        </Field>
        {error && <Note tone="danger">{error}</Note>}
      </form>
    </Modal>
  );
}
