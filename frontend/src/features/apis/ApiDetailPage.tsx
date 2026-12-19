import { useMemo, useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { MoreHorizontal, Pencil, Plus } from 'lucide-react';

import {
  del,
  keys,
  useApplications,
  useCreateCredential,
  useCredentials,
  useDeleteCredential,
  useDeleteProvider,
  useGrants,
  usePingProvider,
  useProviders,
  usePurgeProviderCache,
  useStartAuthorization,
  useUpdateCredential,
  type Grant,
  type Provider,
} from '../../api';
import { leaveFor, navigate, paths } from '../../app/routes';
import { isAdmin, type PageProps } from '../../app/types';
import {
  Badge,
  Button,
  Card,
  ConfirmDialog,
  CopyField,
  DefinitionList,
  Disclosure,
  EmptyState,
  ErrorState,
  IconButton,
  Link,
  LinkButton,
  Menu,
  Note,
  Page,
  PageHeader,
  Section,
  SkeletonLines,
  Table,
  useToast,
  type Column,
  type DefinitionItem,
} from '../../components';
import { useI18n } from '../../i18n';
import {
  API_STATE_TONE,
  SERVICE_STATE_TONE,
  accessSummary,
  accessesOfApi,
  apiStateLabel,
  buildApis,
  credentialInputFor,
  needsSecret,
  serviceState,
  serviceStateLabel,
  type Api,
} from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';
import { gatewayUrl } from '../../lib/gateway';
import { useAccessActions } from '../services/accessActions';
import { useCalls } from '../services/calls';
import { LastCall, RecentCalls } from '../services/RecentCalls';
import { listOf } from '../services/records';

import { EditApiDrawer, RedirectAddress } from './ApiForm';
import { signInNeedsClient } from './apiDraft';
import { SecretModal } from './SecretModal';
import { holdsSecret } from './secretWords';

type Dialog = 'removeSecret' | 'deleteApi' | 'signOut' | null;

/** One API: its secret, where it goes, the services allowed to call it, what was called lately. */
export function ApiDetailPage({ identity, id }: PageProps & { id: string }) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const providers = useProviders();
  const credentials = useCredentials();
  const grants = useGrants();
  const back = { label: t('apis.title'), to: paths.apis };

  const api = useMemo(
    () => buildApis(listOf(providers.data), listOf(credentials.data), listOf(grants.data)).find((candidate) => candidate.id === id),
    [providers.data, credentials.data, grants.data, id],
  );

  const failed = providers.isError ? providers : credentials.isError ? credentials : null;
  if (failed) {
    return (
      <Page>
        <PageHeader title={t('apis.detailTitle')} back={back} />
        <Card>
          <ErrorState message={describe(failed.error)} onRetry={() => void failed.refetch()} retrying={failed.isFetching} />
        </Card>
      </Page>
    );
  }
  if (providers.isPending || credentials.isPending) {
    return (
      <Page>
        <PageHeader title={t('apis.detailTitle')} back={back} />
        <Card>
          <SkeletonLines lines={4} />
        </Card>
      </Page>
    );
  }
  if (!api) {
    return (
      <Page>
        <PageHeader title={t('apis.detailTitle')} back={back} />
        <Card>
          <EmptyState action={<LinkButton to={paths.apis}>{t('common.error.notFoundBack')}</LinkButton>}>{t('common.error.notFound')}</EmptyState>
        </Card>
      </Page>
    );
  }
  return <Loaded api={api} administrator={isAdmin(identity)} />;
}

function Loaded({ api, administrator }: { api: Api; administrator: boolean }) {
  const { t, tc } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();
  const { provider, credential } = api;

  const grants = useGrants();
  const services = useApplications();
  const calls = useCalls();
  const deleteCredential = useDeleteCredential();
  const deleteProvider = useDeleteProvider();
  const access = useAccessActions({ apiId: api.id });

  const [editing, setEditing] = useState(false);
  const [secretOpen, setSecretOpen] = useState(false);
  const [dialog, setDialog] = useState<Dialog>(null);
  const [dialogError, setDialogError] = useState('');
  const client = useQueryClient();
  const [signingOut, setSigningOut] = useState(false);

  const open = (next: Dialog) => {
    setDialogError('');
    setDialog(next);
  };

  const accesses = useMemo(
    () => accessesOfApi(api.id, grants.data ?? []).sort((a, b) => a.applicationName.localeCompare(b.applicationName)),
    [api.id, grants.data],
  );
  const serviceById = useMemo(() => new Map((services.data ?? []).map((service) => [service.id, service])), [services.data]);

  // One primary action on the screen, the next thing to do: add the secret while it is missing, sign
  // in while that is what is owed, give access once the API is usable.
  const next: 'secret' | 'signIn' | 'allow' =
    needsSecret(provider) && !holdsSecret(api) && credential?.status !== 'awaiting_connection' ? 'secret' : api.state === 'waitingSignIn' ? 'signIn' : 'allow';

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

  async function signOut() {
    if (!credential) return;
    setSigningOut(true);
    await run(async () => {
      await del(`/credentials/${encodeURIComponent(credential.id)}/authorization`);
      await client.invalidateQueries({ queryKey: keys.credentials });
    }, t('apis.signIn.signedOut'));
    setSigningOut(false);
  }

  const columns: Column<Grant>[] = [
    {
      key: 'service',
      header: t('apis.services.service'),
      cell: (grant) => (
        <Link to={paths.service(grant.applicationId)} className="link">
          {grant.applicationName}
        </Link>
      ),
    },
    {
      key: 'state',
      header: t('apis.services.state'),
      cell: (grant) => {
        const service = serviceById.get(grant.applicationId);
        const state = service && serviceState(service, calls.lastOfService(service.id));
        return (
          <span className="flex items-center gap-2">
            {state && <Badge tone={SERVICE_STATE_TONE[state]}>{t(serviceStateLabel(state))}</Badge>}
            {!grant.enabled && <Badge>{t('services.apis.accessPaused')}</Badge>}
          </span>
        );
      },
    },
    { key: 'limits', header: t('services.apis.limits'), cell: (grant) => accessSummary(grant, t, tc) },
    { key: 'lastCall', header: t('services.list.lastCall'), cell: (grant) => <LastCall at={calls.lastOfAccess(grant.applicationId, api.id)} /> },
    {
      key: 'actions',
      header: '',
      label: t('common.action.more'),
      actions: true,
      cell: (grant) => (
        <Menu
          label={t('services.access.actionsFor', { name: grant.applicationName })}
          items={access.items(grant)}
          trigger={(props) => <IconButton icon={MoreHorizontal} label={t('services.access.actionsFor', { name: grant.applicationName })} {...props} />}
        />
      ),
    },
  ];

  return (
    <Page>
      <PageHeader
        title={provider.name}
        badge={<Badge tone={API_STATE_TONE[api.state]}>{t(apiStateLabel(api.state))}</Badge>}
        back={{ label: t('apis.title'), to: paths.apis }}
      />

      <Section>
        <SecretCard api={api} primary={next} onEdit={() => setSecretOpen(true)} onSignOut={() => open('signOut')} />
        <DestinationCard provider={provider} administrator={administrator} onEdit={() => setEditing(true)} />

        <Card
          title={t('apis.services.title')}
          count={grants.isSuccess ? accesses.length : undefined}
          flush
          actions={
            <Button variant={next === 'allow' ? 'primary' : 'secondary'} icon={Plus} onClick={access.add}>
              {t('apis.services.allow')}
            </Button>
          }
        >
          {grants.isError ? (
            <ErrorState message={describe(grants.error)} onRetry={() => void grants.refetch()} retrying={grants.isFetching} />
          ) : (
            <Table
              label={t('apis.services.title')}
              columns={columns}
              rows={accesses}
              rowKey={(grant) => grant.id}
              loading={grants.isPending}
              skeletonRows={2}
              empty={<EmptyState>{t('apis.services.empty')}</EmptyState>}
            />
          )}
        </Card>

        <RecentCalls
          calls={calls}
          filter={(call) => call.providerId === api.id}
          other={{ header: t('apis.services.service'), name: (call) => (call.actorId ? serviceById.get(call.actorId)?.name : undefined) }}
          seeAll={{ api: api.id }}
        />

        {(credential || administrator) && (
          <Card title={t('apis.danger.title')}>
            <div className="flex flex-col gap-4">
              {credential && (
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <span className="t-muted">{t('apis.danger.removeSecretLine')}</span>
                  <Button variant="destructive" onClick={() => open('removeSecret')}>
                    {t('apis.danger.removeSecret')}
                  </Button>
                </div>
              )}
              {administrator && (
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <span className="t-muted">{t('apis.danger.deleteLine')}</span>
                  <Button variant="destructive" onClick={() => open('deleteApi')}>
                    {t('apis.danger.delete')}
                  </Button>
                </div>
              )}
            </div>
          </Card>
        )}
      </Section>

      {access.element}
      <SecretModal api={secretOpen ? api : null} onClose={() => setSecretOpen(false)} />
      <EditApiDrawer api={editing ? provider : null} onClose={() => setEditing(false)} />

      <ConfirmDialog
        open={dialog === 'removeSecret'}
        title={t('apis.danger.removeSecretTitle', { name: provider.name })}
        confirmLabel={t('apis.danger.removeSecret')}
        destructive
        pending={deleteCredential.isPending}
        error={dialogError}
        onCancel={() => setDialog(null)}
        onConfirm={() => void run(() => deleteCredential.mutateAsync(credential!.id), t('apis.danger.secretRemoved'))}
      >
        {tc('apis.danger.removeSecretBody', accesses.length, { name: provider.name })}
      </ConfirmDialog>
      <ConfirmDialog
        open={dialog === 'deleteApi'}
        title={t('apis.danger.deleteTitle', { name: provider.name })}
        confirmLabel={t('apis.danger.delete')}
        destructive
        pending={deleteProvider.isPending}
        error={dialogError}
        onCancel={() => setDialog(null)}
        onConfirm={() =>
          void run(async () => {
            await deleteProvider.mutateAsync(provider.id);
            navigate(paths.apis, { replace: true });
          }, t('apis.danger.deleted'))
        }
      >
        {t('apis.danger.deleteBody')}
      </ConfirmDialog>
      <ConfirmDialog
        open={dialog === 'signOut'}
        title={t('apis.signIn.signOutTitle', { name: provider.name })}
        confirmLabel={t('apis.signIn.signOut')}
        destructive
        pending={signingOut}
        error={dialogError}
        onCancel={() => setDialog(null)}
        onConfirm={() => void signOut()}
      >
        {t('apis.signIn.signOutBody')}
      </ConfirmDialog>
    </Page>
  );
}

/** The secret: whether it is there, until when, and the one place it is added or replaced. */
function SecretCard({ api, primary, onEdit, onSignOut }: { api: Api; primary: 'secret' | 'signIn' | 'allow'; onEdit: () => void; onSignOut: () => void }) {
  const { t, tEnum, formatDate, formatRelative } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();
  const { provider, credential } = api;
  const update = useUpdateCredential();
  const create = useCreateCredential();
  const start = useStartAuthorization();
  const [leaving, setLeaving] = useState(false);

  const stores = needsSecret(provider);
  const held = holdsSecret(api);
  const offersSignIn = Boolean(provider.connectionAuthorizationUrl);
  const signedIn = Boolean(credential) && !credential?.awaitingAuthorization && Boolean(credential?.authorizedAt);
  // Signing in needs something to sign in with: the stored secret, or its own OAuth client.
  const signInBlocked = stores && (!held || (signInNeedsClient(provider) && Boolean(credential?.connectionAwaitingSecret)));

  async function togglePause() {
    if (!credential) return;
    try {
      await update.mutateAsync({
        id: credential.id,
        input: { ...credentialInputFor(provider, null, credential.expiresAt ?? null), name: credential.name, enabled: !credential.enabled },
      });
      toast.success(credential.enabled ? t('apis.secret.paused') : t('apis.secret.resumed'));
    } catch (x) {
      toast.error(describe(x));
    }
  }

  async function signIn() {
    setLeaving(true);
    try {
      // An open API has no secret to add first, so the record the sign-in hangs off is written here.
      const record = credential ?? (await create.mutateAsync(credentialInputFor(provider, null)));
      const started = await start.mutateAsync(record.id);
      // A full navigation: the other company draws its own page, and several refuse to be framed.
      leaveFor(started.authorizationUrl);
    } catch (x) {
      toast.error(describe(x));
      setLeaving(false);
    }
  }

  const facts: DefinitionItem[] = [
    { term: t('apis.secret.state'), value: <Badge tone={API_STATE_TONE[api.state]}>{t(apiStateLabel(api.state))}</Badge> },
    { term: t('apis.secret.sentAs'), value: tEnum('common.authType', provider.authType) },
  ];
  if (stores) {
    facts.push({
      term: t('apis.secret.expires'),
      value: credential?.expiresAt ? (
        <span>
          {formatDate(credential.expiresAt)} <span className="t-meta">· {formatRelative(credential.expiresAt)}</span>
        </span>
      ) : held ? (
        <span className="t-muted">{t('apis.secret.noExpiry')}</span>
      ) : null,
    });
    if (credential?.secretRef) facts.push({ term: t('apis.secret.storedAt'), value: <span className="t-code">{credential.secretRef}</span> });
  }
  if (offersSignIn && signedIn) {
    facts.push({
      term: t('apis.signIn.account'),
      value: (
        <span>
          {credential?.authorizedSubject ?? t('apis.signIn.unknownAccount')}
          {credential?.authorizedAt && <span className="t-meta"> · {formatRelative(credential.authorizedAt)}</span>}
        </span>
      ),
    });
  }

  return (
    <Card
      title={t('apis.secret.title')}
      actions={
        <>
          {credential && held && (
            <Button onClick={() => void togglePause()} loading={update.isPending}>
              {credential.enabled ? t('common.action.pause') : t('common.action.resume')}
            </Button>
          )}
          {stores && (
            <Button variant={primary === 'secret' ? 'primary' : 'secondary'} onClick={onEdit}>
              {held ? t('common.action.replace') : t('apis.secret.add')}
            </Button>
          )}
        </>
      }
    >
      <div className="flex flex-col gap-4">
        {credential?.requestedAt && !held && (
          <Note tone="warning" role="note">
            {credential.requestedBy
              ? t('apis.secret.requestedBy', { assistant: credential.requestedBy, when: formatRelative(credential.requestedAt) })
              : t('apis.secret.requested', { when: formatRelative(credential.requestedAt) })}
          </Note>
        )}
        {!stores && !offersSignIn && <p className="t-muted">{t('apis.secret.none')}</p>}
        <DefinitionList items={facts} />
        {offersSignIn && (
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <span className="t-muted">{signedIn ? t('apis.signIn.done') : signInBlocked ? t('apis.signIn.blocked') : t('apis.signIn.needed')}</span>
              {signedIn ? (
                <Button variant="destructive" onClick={onSignOut}>
                  {t('apis.signIn.signOut')}
                </Button>
              ) : (
                <Button variant={primary === 'signIn' && !signInBlocked ? 'primary' : 'secondary'} onClick={() => void signIn()} loading={leaving} disabled={signInBlocked}>
                  {t('apis.signIn.action', { name: provider.name })}
                </Button>
              )}
            </div>
            {!signedIn && <RedirectAddress />}
          </div>
        )}
      </div>
    </Card>
  );
}

/** Where the API lives and how Janus presents itself there. An administrator edits it; everyone reads it. */
function DestinationCard({ provider, administrator, onEdit }: { provider: Provider; administrator: boolean; onEdit: () => void }) {
  const { t, tc, tEnum, formatDuration, formatNumber } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();
  const ping = usePingProvider();
  const purge = usePurgeProviderCache();

  async function clearCache() {
    try {
      const { purged } = await purge.mutateAsync(provider.id);
      toast.success(tc('apis.destination.cacheCleared', purged));
    } catch (x) {
      toast.error(describe(x));
    }
  }

  const facts: DefinitionItem[] = [
    { term: t('apis.destination.gateway'), value: <CopyField value={gatewayUrl(provider.slug)} copyLabel={t('apis.destination.copyGateway')} /> },
    { term: t('apis.field.baseUrl'), value: <span className="t-code">{provider.baseUrl}</span> },
    { term: t('apis.field.authType'), value: tEnum('common.authType', provider.authType) },
  ];
  if (provider.headerName) facts.push({ term: t('apis.field.headerName'), value: <span className="t-code">{provider.headerName}</span> });
  if (provider.queryParameter) facts.push({ term: t('apis.field.queryParameter'), value: <span className="t-code">{provider.queryParameter}</span> });
  if (!provider.enabled) facts.push({ term: t('apis.destination.calls'), value: <Badge>{t('apis.destination.refused')}</Badge> });
  if (ping.isPending || ping.data || ping.isError) {
    facts.push({
      term: t('apis.destination.reachable'),
      value: ping.isPending ? (
        <span className="t-muted">{t('common.state.working')}</span>
      ) : ping.data?.reachable ? (
        <span className="flex items-center gap-2">
          <Badge tone="success">{t('apis.ping.ANSWERED')}</Badge>
          <span className="t-meta">
            {ping.data.status} · {formatDuration(ping.data.millis)}
          </span>
        </span>
      ) : (
        <Badge tone="danger">{ping.data ? tEnum('apis.ping', ping.data.reason) : t('apis.ping.UNREACHABLE')}</Badge>
      ),
    });
  }

  const code = (value?: string) => value && <span className="t-code">{value}</span>;
  const advanced: DefinitionItem[] = [];
  if (provider.authType === 'OAUTH2_CLIENT_CREDENTIALS') {
    advanced.push(
      { term: t('apis.field.tokenUrl'), value: code(provider.tokenUrl) },
      { term: t('apis.field.scopes'), value: code(provider.tokenScopes) },
      { term: t('apis.field.clientIdHeader'), value: code(provider.clientIdHeader) },
      { term: t('apis.field.clientAuth'), value: provider.tokenClientAuth === 'POST' ? t('apis.field.clientAuthPost') : t('apis.field.clientAuthBasic') },
    );
  }
  if (provider.authType === 'HMAC_SIGNATURE') {
    advanced.push(
      { term: t('apis.field.signTemplate'), value: code(provider.signatureTemplate) },
      {
        term: t('apis.field.signAlgorithm'),
        value: `${provider.signatureAlgorithm === 'HMAC_SHA512' ? 'HMAC-SHA512' : 'HMAC-SHA256'}, ${provider.signatureEncoding === 'BASE64' ? 'Base64' : t('apis.field.signHex')}`,
      },
      { term: t('apis.destination.signatureIn'), value: code(provider.signatureHeader ?? provider.signatureParameter) },
      { term: t('apis.destination.timestampIn'), value: code(provider.timestampHeader ?? provider.timestampParameter) },
    );
  }
  if (provider.connectionAuthorizationUrl) {
    advanced.push(
      { term: t('apis.field.authorizationUrl'), value: code(provider.connectionAuthorizationUrl) },
      { term: t('apis.field.signInTokenUrl'), value: code(provider.connectionTokenUrl) },
      { term: t('apis.field.signInScopes'), value: code(provider.connectionScopes) },
    );
  }
  advanced.push(
    {
      term: t('apis.destination.cache'),
      value: !provider.cacheEnabled
        ? t('apis.destination.cacheOff')
        : provider.cacheTtlSeconds > 0
          ? t('apis.destination.cacheFor', { duration: formatDuration(provider.cacheTtlSeconds * 1000) })
          : t('apis.destination.cacheUpstream'),
    },
    {
      term: t('apis.destination.json'),
      value: provider.normalizeJson
        ? provider.jsonArrayPaths
          ? t('apis.destination.jsonArrays', { paths: provider.jsonArrayPaths })
          : t('apis.destination.on')
        : t('apis.destination.off'),
    },
    {
      term: t('apis.destination.graphql'),
      value: provider.graphqlPath ? (
        <span>
          <span className="t-code">{provider.graphqlPath}</span>
          {(provider.graphqlMaxDepth || provider.graphqlMaxAliases) ? (
            <span className="t-meta">
              {' '}
              · {t('apis.destination.graphqlLimits', { depth: provider.graphqlMaxDepth || '∞', aliases: provider.graphqlMaxAliases || '∞' })}
            </span>
          ) : null}
        </span>
      ) : (
        t('apis.destination.off')
      ),
    },
    {
      term: t('apis.destination.rateLimit'),
      value:
        provider.rateLimitPerMinute > 0
          ? t('apis.destination.rateLimitValue', { count: formatNumber(provider.rateLimitPerMinute), burst: formatNumber(provider.rateLimitBurst) })
          : t('apis.destination.noRateLimit'),
    },
  );
  if (provider.allowPrivateDestination) advanced.push({ term: t('apis.destination.private'), value: t('apis.destination.on') });

  return (
    <Card
      title={t('apis.destination.title')}
      actions={
        administrator && (
          <>
            <Button onClick={() => ping.mutate(provider.id)} loading={ping.isPending}>
              {t('apis.destination.test')}
            </Button>
            <Button icon={Pencil} onClick={onEdit}>
              {t('common.action.edit')}
            </Button>
          </>
        )
      }
    >
      <div className="flex flex-col gap-4">
        <DefinitionList items={facts} />
        <Disclosure summary={t('apis.advanced.title')}>
          <div className="flex flex-col items-start gap-4">
            <DefinitionList items={advanced} />
            {administrator && provider.cacheEnabled && (
              <Button onClick={() => void clearCache()} loading={purge.isPending}>
                {t('apis.destination.clearCache')}
              </Button>
            )}
          </div>
        </Disclosure>
      </div>
    </Card>
  );
}
