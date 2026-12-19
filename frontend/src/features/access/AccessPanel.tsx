import { useId, useMemo, useState, type FormEvent } from 'react';

import {
  GRAPHQL_OPERATIONS,
  HTTP_METHODS,
  useApplications,
  useCreateCredential,
  useCreateGrant,
  useCredentials,
  useGrants,
  useProviders,
  useUpdateGrant,
  type Application,
  type Credential,
  type Grant,
  type GraphQlOperation,
  type HttpMethod,
  type Provider,
} from '../../api';
import { paths } from '../../app/routes';
import {
  Button,
  Checkbox,
  DefinitionList,
  Disclosure,
  Drawer,
  EmptyState,
  ErrorState,
  Field,
  Input,
  Link,
  LinkButton,
  Note,
  Select,
  SkeletonLines,
  useToast,
} from '../../components';
import { useI18n } from '../../i18n';
import { apiState, apiStateLabel, credentialFor, credentialInputFor, needsSecret } from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';
import { absolutePath } from '../../lib/gateway';

/**
 * Giving access is ONE panel, opened from a Service page ("Add an API": `serviceId` is fixed, the
 * API is picked) or from an API page ("Allow a service": `apiId` is fixed, the service is picked).
 * With `accessId` it edits the limits of an access that exists. Same component, same result.
 */
export type AccessPanelProps = {
  open: boolean;
  onClose: () => void;
  /** The service the access is for, when opened from its page. */
  serviceId?: string;
  /** The API the access is to, when opened from its page. */
  apiId?: string;
  /** An existing access, to edit its limits. */
  accessId?: string;
};

export function AccessPanel({ open, ...rest }: AccessPanelProps) {
  // Mounted only while open: every opening starts from the records, never from the last visit.
  return open ? <Panel {...rest} /> : null;
}

function Panel({ onClose, serviceId, apiId, accessId }: Omit<AccessPanelProps, 'open'>) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const services = useApplications();
  const providers = useProviders();
  const credentials = useCredentials();
  const grants = useGrants();
  const [pending, setPending] = useState(false);
  const formId = useId();

  const queries = [services, providers, credentials, grants];
  const failed = queries.find((query) => query.isError);
  const loading = queries.some((query) => query.isPending);
  const access = accessId ? grants.data?.find((grant) => grant.id === accessId) : undefined;

  const title = accessId ? t('access.editLimits') : serviceId && !apiId ? t('access.addApi') : apiId && !serviceId ? t('access.allowService') : t('access.title');

  const ready = !loading && !failed && (!accessId || access);

  return (
    <Drawer
      open
      onClose={onClose}
      title={title}
      sealed={pending}
      footer={
        ready ? (
          <>
            <Button onClick={onClose} disabled={pending}>
              {t('common.action.cancel')}
            </Button>
            <Button variant="primary" type="submit" form={formId} loading={pending}>
              {accessId ? t('access.submitSave') : t('access.submitAdd')}
            </Button>
          </>
        ) : undefined
      }
    >
      {failed ? (
        <ErrorState message={describe(failed.error)} onRetry={() => queries.forEach((query) => query.isError && void query.refetch())} retrying={queries.some((query) => query.isRefetching)} />
      ) : loading ? (
        <SkeletonLines lines={5} />
      ) : accessId && !access ? (
        <ErrorState message={t('common.error.notFound')} />
      ) : (
        <AccessForm
          formId={formId}
          services={services.data ?? []}
          providers={providers.data ?? []}
          credentials={credentials.data ?? []}
          grants={grants.data ?? []}
          serviceId={access?.applicationId ?? serviceId}
          apiId={access?.providerId ?? apiId}
          access={access}
          onPending={setPending}
          onClose={onClose}
        />
      )}
    </Drawer>
  );
}

const toCount = (value: string) => Math.max(0, Math.floor(Number(value) || 0));

function AccessForm({
  formId,
  services,
  providers,
  credentials,
  grants,
  serviceId: fixedServiceId,
  apiId: fixedApiId,
  access,
  onPending,
  onClose,
}: {
  formId: string;
  services: Application[];
  providers: Provider[];
  credentials: Credential[];
  grants: Grant[];
  serviceId?: string;
  apiId?: string;
  access?: Grant;
  onPending: (pending: boolean) => void;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const createCredential = useCreateCredential();
  const createGrant = useCreateGrant();
  const updateGrant = useUpdateGrant();

  const [pickedService, setPickedService] = useState('');
  const [pickedApi, setPickedApi] = useState('');
  const [path, setPath] = useState(access?.pathPrefix ?? '');
  const [methods, setMethods] = useState<HttpMethod[]>(access?.methods ?? []);
  const [perMinute, setPerMinute] = useState(access?.rateLimitPerMinute ? String(access.rateLimitPerMinute) : '');
  const [burst, setBurst] = useState(access?.rateLimitBurst ? String(access.rateLimitBurst) : '');
  const [operations, setOperations] = useState<GraphQlOperation[]>(access?.graphqlOperations ?? []);
  const [fields, setFields] = useState((access?.graphqlRootFields ?? []).join(', '));
  const [asAccount, setAsAccount] = useState(access?.allowAccountIdentity ?? true);
  const [error, setError] = useState('');
  const [missing, setMissing] = useState(false);

  const serviceId = fixedServiceId ?? pickedService;
  const apiId = fixedApiId ?? pickedApi;
  const service = services.find((s) => s.id === serviceId);
  const api = providers.find((p) => p.id === apiId);
  const credential = api ? credentialFor(api.id, credentials) : undefined;
  // A secret is typed on the API's page and nowhere else: without one there is nothing to give.
  const lacksSecret = Boolean(api) && !access && needsSecret(api!) && (!credential || credential.status === 'awaiting_secret' || credential.status === 'expired');

  // One access per pair: what is already allowed is not offered a second time.
  const serviceOptions = useMemo(
    () =>
      [...services]
        .filter((s) => !apiId || !grants.some((g) => g.applicationId === s.id && g.providerId === apiId))
        .sort((a, b) => a.name.localeCompare(b.name))
        .map((s) => ({ value: s.id, label: s.name })),
    [services, grants, apiId],
  );
  const apiOptions = useMemo(
    () =>
      [...providers]
        .filter((p) => !serviceId || !grants.some((g) => g.providerId === p.id && g.applicationId === serviceId))
        .sort((a, b) => a.name.localeCompare(b.name))
        .map((p) => {
          const s = apiState(p, credentialFor(p.id, credentials));
          return { value: p.id, label: s === 'ready' ? p.name : `${p.name} · ${t(apiStateLabel(s))}` };
        }),
    [providers, grants, credentials, serviceId, t],
  );

  // Shown on a GraphQL API, and wherever such a limit already stands: a save must not drop it unseen.
  const graphql = Boolean(api?.graphqlPath) || operations.length > 0 || fields.trim() !== '';
  const offersAccount = Boolean(api?.connectionAuthorizationUrl ?? credential?.connectionAuthorizationUrl);

  if (!access && !fixedServiceId && serviceOptions.length === 0) {
    return <EmptyState action={<LinkButton to={paths.services}>{t('access.openServices')}</LinkButton>}>{t('access.noService')}</EmptyState>;
  }
  if (!access && !fixedApiId && apiOptions.length === 0) {
    return <EmptyState action={<LinkButton to={paths.apis}>{t('access.openApis')}</LinkButton>}>{t('access.noApi')}</EmptyState>;
  }

  const toggle = <T,>(list: T[], value: T) => (list.includes(value) ? list.filter((item) => item !== value) : [...list, value]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!service || !api) {
      setMissing(true);
      return;
    }
    if (lacksSecret) return;
    setError('');
    onPending(true);
    try {
      // An open API stores no secret, but an access still hangs off the account's record for it.
      const held = access ? { id: access.credentialId } : (credential ?? (await createCredential.mutateAsync(credentialInputFor(api, null))));
      // The whole record on every write: the endpoint replaces, it does not patch.
      const input = {
        applicationId: service.id,
        providerId: api.id,
        credentialId: held.id,
        enabled: access?.enabled ?? true,
        rateLimitPerMinute: toCount(perMinute),
        rateLimitBurst: toCount(burst),
        pathPrefix: absolutePath(path) || null,
        // In the order the console offers them, whatever order they were ticked in.
        methods: HTTP_METHODS.filter((method) => methods.includes(method)),
        allowAccountIdentity: asAccount,
        graphqlOperations: GRAPHQL_OPERATIONS.filter((operation) => operations.includes(operation)),
        graphqlRootFields: fields
          .split(',')
          .map((field) => field.trim())
          .filter(Boolean),
      };
      if (access) await updateGrant.mutateAsync({ id: access.id, input });
      else await createGrant.mutateAsync(input);
      toast.success(access ? t('access.saved') : t('access.added', { service: service.name, api: api.name }));
      onPending(false);
      onClose();
    } catch (x) {
      setError(describe(x));
      onPending(false);
    }
  }

  const fixed = [
    ...(fixedServiceId ? [{ term: t('access.service'), value: service?.name ?? access?.applicationName }] : []),
    ...(fixedApiId ? [{ term: t('access.api'), value: api?.name ?? access?.providerName }] : []),
  ];

  return (
    <form id={formId} className="stack" onSubmit={submit} noValidate>
      {fixed.length > 0 && <DefinitionList items={fixed} />}

      {!fixedServiceId && (
        <Field label={t('access.service')} error={missing && !service ? t('access.chooseService') : undefined}>
          <Select options={serviceOptions} placeholder={t('access.chooseService')} value={pickedService} onChange={(e) => setPickedService(e.target.value)} />
        </Field>
      )}
      {!fixedApiId && (
        <Field label={t('access.api')} error={missing && !api ? t('access.chooseApi') : undefined}>
          <Select options={apiOptions} placeholder={t('access.chooseApi')} value={pickedApi} onChange={(e) => setPickedApi(e.target.value)} />
        </Field>
      )}

      {lacksSecret && api && (
        <Note tone="warning" role="status">
          {t('access.noSecret', { api: api.name })}{' '}
          <Link to={paths.api(api.id)} className="link">
            {t('access.addSecret')}
          </Link>
        </Note>
      )}

      <Disclosure summary={t('access.limits')} defaultOpen={Boolean(access)}>
        <div className="stack">
          <Field label={t('access.path')} help={t('access.pathHelp')} optional>
            <Input code placeholder="/v1/orders" autoComplete="off" spellCheck={false} value={path} onChange={(e) => setPath(e.target.value)} />
          </Field>

          <fieldset className="field">
            <legend className="field-label">{t('access.methods')}</legend>
            <div className="flex flex-wrap gap-x-4 gap-y-2">
              {HTTP_METHODS.map((method) => (
                <Checkbox key={method} label={method} checked={methods.includes(method)} onChange={() => setMethods((held) => toggle(held, method))} />
              ))}
            </div>
            <p className="field-help">{t('access.methodsHelp')}</p>
          </fieldset>

          <div className="grid grid-cols-2 gap-4">
            <Field label={t('access.perMinute')} help={t('access.perMinuteHelp')} optional>
              <Input type="number" inputMode="numeric" min={0} max={1000000} value={perMinute} onChange={(e) => setPerMinute(e.target.value)} />
            </Field>
            <Field label={t('access.burst')} help={t('access.burstHelp')} optional>
              <Input type="number" inputMode="numeric" min={0} max={100000} value={burst} onChange={(e) => setBurst(e.target.value)} />
            </Field>
          </div>

          {graphql && (
            <>
              <fieldset className="field">
                <legend className="field-label">{t('access.graphqlOperations')}</legend>
                <div className="flex flex-wrap gap-x-4 gap-y-2">
                  {GRAPHQL_OPERATIONS.map((operation) => (
                    <Checkbox
                      key={operation}
                      label={operation.toLowerCase()}
                      checked={operations.includes(operation)}
                      onChange={() => setOperations((held) => toggle(held, operation))}
                    />
                  ))}
                </div>
                <p className="field-help">{t('access.graphqlOperationsHelp')}</p>
              </fieldset>
              <Field label={t('access.graphqlFields')} help={t('access.graphqlFieldsHelp')} optional>
                <Input code placeholder="orders, customer" autoComplete="off" spellCheck={false} value={fields} onChange={(e) => setFields(e.target.value)} />
              </Field>
            </>
          )}

          {(offersAccount || !asAccount) && (
            <Checkbox label={t('access.asAccount')} help={t('access.asAccountHelp')} checked={asAccount} onChange={() => setAsAccount((held) => !held)} />
          )}
        </div>
      </Disclosure>

      {error && (
        <Note tone="danger" role="alert">
          {error}
        </Note>
      )}
    </form>
  );
}
