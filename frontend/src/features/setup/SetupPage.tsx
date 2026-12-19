import { useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import { useQueryClient } from '@tanstack/react-query';

import {
  del,
  keys,
  post,
  useApplications,
  useCredentials,
  useGrants,
  useProviderCapabilities,
  useProviders,
  type Credential,
  type Grant,
  type IssuedApplication,
  type Provider,
} from '../../api';
import { navigate, paths, useSearchParams } from '../../app/routes';
import { isAdmin, type PageProps } from '../../app/types';
import { Button, Card, ErrorState, LinkButton, Note, Page, PageHeader, SkeletonLines, Stepper } from '../../components';
import { useSecretInput } from '../../hooks/useSecretInput';
import { useI18n } from '../../i18n';
import { buildApis, credentialInputFor } from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';
import { lacksSecret, signInNeedsClient } from '../../lib/secret';

import { ApiStep, type ApiMode } from './ApiStep';
import { draftErrors, NEW_API, toProviderInput, type ApiDraft } from './draft';
import { ReadyStep, type Connected } from './ReadyStep';
import { ServiceStep } from './ServiceStep';
import './setup.css';

type Step = 0 | 1 | 2;

/**
 * The setup flow: an API, a service, and the proof that one can call the other, on one page.
 *
 * Nothing is written before "Connect": the first two steps only collect, so going back loses nothing
 * and leaving leaves nothing behind. The records are then created in dependency order and, if a
 * later one is refused, removed in reverse: a failure never leaves half of it for the reader to find.
 */
export function SetupPage({ identity }: PageProps) {
  const { t } = useI18n();
  const describe = useErrorMessage();
  const client = useQueryClient();
  const admin = isAdmin(identity);
  const asked = useSearchParams();

  const services = useApplications();
  const providers = useProviders();
  const credentials = useCredentials();
  const grants = useGrants();
  const allowLocal = useProviderCapabilities().data?.privateDestinations ?? false;

  const [step, setStep] = useState<Step>(0);
  const [mode, setMode] = useState<ApiMode | null>(null);
  const [search, setSearch] = useState('');
  const [pickedId, setPickedId] = useState(asked.get('api') ?? '');
  const [draft, setDraft] = useState<ApiDraft>(NEW_API);
  // Held out of render state, and kept across a step back: see `useSecretInput`.
  const pickedSecret = useSecretInput();
  const newSecret = useSecretInput();
  const signInClient = useSecretInput();
  const [choice, setChoice] = useState(asked.get('service') ?? '');
  const [name, setName] = useState('');
  /** Which steps were submitted incomplete: from then on their gaps are said field by field. */
  const [checked, setChecked] = useState<Record<number, boolean>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [connected, setConnected] = useState<Connected | null>(null);
  const body = useRef<HTMLDivElement>(null);

  const records = [services, providers, credentials, grants];
  const failed = records.find((query) => query.isError);
  const loading = records.some((query) => query.isPending);

  const apis = useMemo(
    () => buildApis(providers.data ?? [], credentials.data ?? [], grants.data ?? []),
    [providers.data, credentials.data, grants.data],
  );
  const allServices = useMemo(() => [...(services.data ?? [])].sort((a, b) => a.name.localeCompare(b.name)), [services.data]);

  // An administrator facing an empty catalogue has only one thing to do: describe the API.
  const effectiveMode: ApiMode = !admin ? 'catalogue' : (mode ?? (apis.length === 0 ? 'new' : 'catalogue'));
  const picked = apis.find((api) => api.id === pickedId);
  const service = allServices.find((s) => s.id === choice);
  const errors = draftErrors(draft);

  // One field per source: what was typed for a new API is not offered to one from the catalogue.
  const secret = effectiveMode === 'new' ? newSecret : pickedSecret;
  const asksSecret = effectiveMode === 'new' ? draft.authType !== 'NONE' : picked ? lacksSecret(picked.provider, picked.credential) : false;
  const apiComplete = (effectiveMode === 'new' ? Object.keys(errors).length === 0 : Boolean(picked)) && (!asksSecret || secret.filled);

  const trimmed = name.trim();
  const nameError = service
    ? undefined
    : trimmed === ''
      ? t('setup.service.nameRequired')
      : allServices.some((s) => s.name.toLowerCase() === trimmed.toLowerCase())
        ? t('setup.service.nameTaken')
        : undefined;

  // Each step opens on its first field, so the keyboard carries on where the button left it.
  useEffect(() => {
    if (step === 2) return;
    body.current?.querySelector<HTMLElement>('input:not([type="radio"]), select')?.focus({ preventScroll: true });
  }, [step, loading]);

  /** Every list this flow can have written to, told at once that it is out of date. */
  const refresh = () =>
    Promise.all(
      [keys.providers, keys.credentials, keys.applications, keys.grants, keys.notifications, keys.agentFile, ['audit']].map((key) =>
        client.invalidateQueries({ queryKey: key }),
      ),
    );

  async function connect() {
    setBusy(true);
    setError('');
    // Created in dependency order, unwound in reverse if a later one is refused.
    const undo: (() => Promise<unknown>)[] = [];
    try {
      let api: Provider;
      let held: Credential | undefined;
      if (effectiveMode === 'new') {
        const created = await post<Provider>('/providers', toProviderInput(draft));
        undo.push(() => del(`/providers/${created.id}`));
        api = created;
      } else {
        api = picked!.provider;
        held = picked!.credential;
      }

      const typedClient = signInNeedsClient(api) && signInClient.filled ? signInClient.read() : undefined;
      if (held?.status === 'awaiting_secret') {
        // An assistant asked for this secret: answering its request is what makes the record usable.
        held = await post<Credential>(`/credentials/${encodeURIComponent(held.id)}/secret`, typedClient ? { secret: secret.read(), connectionSecret: typedClient } : { secret: secret.read() });
      } else if (!held || lacksSecret(api, held)) {
        // An open API stores nothing, but the access still hangs off the account's record for it.
        const input = credentialInputFor(api, api.authType === 'NONE' ? null : secret.read());
        const created = await post<Credential>('/credentials', typedClient ? { ...input, connectionSecret: typedClient } : input);
        undo.push(() => del(`/credentials/${created.id}`));
        held = created;
      }

      let target = service;
      let apiKey: string | undefined;
      if (!target) {
        const issued = await post<IssuedApplication>('/applications', { name: trimmed, description: null, enabled: true, allowedOrigins: [] });
        undo.push(() => del(`/applications/${issued.application.id}`));
        target = issued.application;
        apiKey = issued.apiKey;
      }

      const serviceId = target.id;
      if (!(grants.data ?? []).some((grant) => grant.applicationId === serviceId && grant.providerId === api.id)) {
        await post<Grant>('/grants', {
          applicationId: serviceId,
          providerId: api.id,
          credentialId: held.id,
          enabled: true,
          // No limit of its own: limits are added on the service's page, by whoever wants one.
          rateLimitPerMinute: 0,
          rateLimitBurst: 0,
        });
      }

      // Accepted: nothing on this page holds them any longer.
      pickedSecret.clear();
      newSecret.clear();
      signInClient.clear();
      await refresh();
      setConnected({ service: target, api, held, apiKey });
      setStep(2);
    } catch (x) {
      for (const rollback of undo.reverse()) await rollback().catch(() => undefined);
      await refresh().catch(() => undefined);
      setError(t('setup.failed', { reason: describe(x) }));
    } finally {
      setBusy(false);
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    if (step === 0) {
      if (!apiComplete) return setChecked((seen) => ({ ...seen, 0: true }));
      setError('');
      setStep(1);
    } else if (step === 1) {
      if (nameError) return setChecked((seen) => ({ ...seen, 1: true }));
      void connect();
    } else if (connected) {
      navigate(paths.service(connected.service.id));
    }
  }

  const steps = [t('setup.steps.api'), t('setup.steps.service'), t('setup.steps.ready')];
  // A user facing an empty catalogue has nothing to continue with.
  const stuck = !admin && apis.length === 0;

  return (
    <Page>
      <PageHeader title={t('setup.title')} back={{ label: t('setup.back'), to: paths.overview }} />
      <form
        className="setup"
        onSubmit={submit}
        noValidate
        // Enter in the search narrows the list; it does not ask to move on.
        onKeyDown={(event) => {
          if (event.key === 'Enter' && event.target instanceof HTMLInputElement && event.target.type === 'search') event.preventDefault();
        }}
      >
        <Stepper label={t('setup.steps.label')} steps={steps} current={step} />
        <Card
          title={steps[step]}
          footer={
            loading || failed ? undefined : (
              <div className="setup-foot">
                {step === 0 && <LinkButton to={paths.overview}>{t('common.action.cancel')}</LinkButton>}
                {step === 1 && (
                  <Button onClick={() => setStep(0)} disabled={busy}>
                    {t('common.action.back')}
                  </Button>
                )}
                {step === 2 && <span />}
                {!(step === 0 && stuck) && (
                  <Button variant="primary" type="submit" loading={busy}>
                    {step === 0 ? t('common.action.next') : step === 1 ? t('setup.connect') : t('common.action.done')}
                  </Button>
                )}
              </div>
            )
          }
        >
          <div ref={body} className="stack">
            {failed ? (
              <ErrorState
                message={describe(failed.error)}
                onRetry={() => records.forEach((query) => query.isError && void query.refetch())}
                retrying={records.some((query) => query.isRefetching)}
              />
            ) : loading ? (
              <SkeletonLines lines={4} />
            ) : step === 0 ? (
              <ApiStep
                admin={admin}
                apis={apis}
                mode={effectiveMode}
                onMode={setMode}
                search={search}
                onSearch={setSearch}
                picked={picked}
                onPick={(id) => {
                  // The secret typed for one API is not the secret of the next.
                  if (id !== pickedId) {
                    pickedSecret.clear();
                    signInClient.clear();
                  }
                  setPickedId(id);
                }}
                draft={draft}
                onDraft={(patch) => setDraft((current) => ({ ...current, ...patch }))}
                allowLocal={allowLocal}
                secret={secret}
                signInClient={signInClient}
                checked={Boolean(checked[0])}
                errors={errors}
              />
            ) : step === 1 ? (
              <ServiceStep services={allServices} choice={service ? choice : ''} onChoice={setChoice} name={name} onName={setName} error={checked[1] ? nameError : undefined} />
            ) : (
              connected && <ReadyStep connected={connected} />
            )}
            {error && step === 1 && (
              <Note tone="danger" role="alert">
                {error}
              </Note>
            )}
          </div>
        </Card>
      </form>
    </Page>
  );
}
