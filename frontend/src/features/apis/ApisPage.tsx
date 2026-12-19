import { useMemo, useState } from 'react';
import { Plus } from 'lucide-react';

import { useCredentials, useGrants, useProviders } from '../../api';
import { navigate, paths } from '../../app/routes';
import { isAdmin, type PageProps } from '../../app/types';
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  Page,
  PageHeader,
  Pagination,
  SearchInput,
  Select,
  Table,
  Toolbar,
  ToolbarEnd,
  type Column,
} from '../../components';
import { useI18n } from '../../i18n';
import { API_STATE_TONE, apiStateLabel, buildApis, needsSecret, type Api, type ApiState } from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';
import { gatewayPath } from '../../lib/gateway';
import { listOf } from '../services/records';

import { NewApiDrawer } from './ApiForm';
import { SecretModal } from './SecretModal';
import { holdsSecret } from './secretWords';

const PAGE_SIZE = 25;
const STATES: ApiState[] = ['ready', 'secretMissing', 'requested', 'waitingSignIn', 'expiresSoon', 'expired', 'paused'];

/** Whether the row's own action is "Add secret": an API that stores one, and the account holds none. */
const wantsSecret = (api: Api) => needsSecret(api.provider) && !holdsSecret(api) && api.credential?.status !== 'awaiting_connection';

/** APIs: every destination the account can use, and whether its secret is there. */
export function ApisPage({ identity }: PageProps) {
  const { t, tEnum, formatNumber, formatDate } = useI18n();
  const describe = useErrorMessage();
  const administrator = isAdmin(identity);
  const providers = useProviders();
  const credentials = useCredentials();
  const grants = useGrants();

  const [query, setQuery] = useState('');
  const [state, setState] = useState('');
  const [page, setPage] = useState(0);
  const [creating, setCreating] = useState(false);
  const [secretFor, setSecretFor] = useState<string | null>(null);

  const all = useMemo(() => buildApis(listOf(providers.data), listOf(credentials.data), listOf(grants.data)), [providers.data, credentials.data, grants.data]);
  const needle = query.trim().toLowerCase();
  const matching = all.filter(
    (api) => (!state || api.state === state) && (!needle || [api.provider.name, api.provider.slug, api.provider.baseUrl].some((value) => value.toLowerCase().includes(needle))),
  );
  const totalPages = Math.ceil(matching.length / PAGE_SIZE);
  const current = Math.min(page, Math.max(totalPages - 1, 0));
  const rows = matching.slice(current * PAGE_SIZE, (current + 1) * PAGE_SIZE);

  const loading = providers.isPending || credentials.isPending;
  const failed = providers.isError ? providers : credentials.isError ? credentials : null;

  const columns: Column<Api>[] = [
    { key: 'name', header: t('apis.list.name'), cell: (api) => <span className="t-strong">{api.provider.name}</span> },
    { key: 'address', header: t('apis.list.address'), cell: (api) => <span className="t-code">{gatewayPath(api.provider.slug)}</span> },
    { key: 'auth', header: t('apis.list.authType'), cell: (api) => tEnum('common.authType', api.provider.authType) },
    {
      key: 'secret',
      header: t('apis.list.secret'),
      cell: (api) => (
        <span className="flex items-center gap-2">
          <Badge tone={API_STATE_TONE[api.state]}>{t(apiStateLabel(api.state))}</Badge>
          {api.credential?.expiresAt && holdsSecret(api) && (
            <span className="t-meta">{t('apis.list.expires', { date: formatDate(api.credential.expiresAt) })}</span>
          )}
        </span>
      ),
    },
    { key: 'usedBy', header: t('apis.list.usedBy'), numeric: true, cell: (api) => formatNumber(api.usedBy) },
    {
      key: 'actions',
      header: '',
      label: t('apis.list.actions'),
      actions: true,
      // An empty fragment rather than nothing: a row with no action of its own is not a missing value.
      cell: (api) =>
        wantsSecret(api) ? (
          <Button onClick={() => setSecretFor(api.id)} aria-label={t('apis.list.addSecretFor', { name: api.provider.name })}>
            {t('apis.secret.add')}
          </Button>
        ) : (
          <></>
        ),
    },
  ];

  const newButton = administrator ? (
    <Button variant="primary" icon={Plus} onClick={() => setCreating(true)}>
      {t('apis.list.new')}
    </Button>
  ) : undefined;

  const empty = !loading && !failed && all.length === 0;

  return (
    <Page>
      <PageHeader title={t('apis.title')} />
      {failed ? (
        <Card>
          <ErrorState message={describe(failed.error)} onRetry={() => void failed.refetch()} retrying={failed.isFetching} />
        </Card>
      ) : empty ? (
        <Card>
          <EmptyState action={newButton}>{administrator ? t('apis.list.empty') : t('apis.list.emptyUser')}</EmptyState>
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
              label={t('apis.list.search')}
              placeholder={t('apis.list.searchPlaceholder')}
            />
            <Select
              quiet
              aria-label={t('apis.list.stateFilter')}
              value={state}
              onChange={(event) => {
                setState(event.target.value);
                setPage(0);
              }}
              placeholder={t('apis.list.allStates')}
              options={STATES.map((value) => ({ value, label: t(apiStateLabel(value)) }))}
            />
            {newButton && <ToolbarEnd>{newButton}</ToolbarEnd>}
          </Toolbar>
          <Card flush>
            <Table
              label={t('apis.title')}
              columns={columns}
              rows={rows}
              rowKey={(api) => api.id}
              onRowClick={(api) => navigate(paths.api(api.id))}
              loading={loading}
              empty={<EmptyState>{t('common.state.noResults')}</EmptyState>}
            />
          </Card>
          <Pagination page={current} totalPages={totalPages} total={matching.length} onChange={setPage} />
        </>
      )}

      <NewApiDrawer
        open={creating}
        onClose={() => setCreating(false)}
        onCreated={(api) => {
          setCreating(false);
          navigate(paths.api(api.id));
        }}
      />
      <SecretModal api={all.find((api) => api.id === secretFor) ?? null} onClose={() => setSecretFor(null)} />
    </Page>
  );
}
