import { useState } from 'react';

import { useMcpServer, useOAuthCallback, useProviderCapabilities, useSettings, useUpdateSettings } from '../../api';
import { Badge, Button, Card, DefinitionList, ErrorState, Field, Select, Skeleton, SkeletonLines, useToast } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

/** The usual cadences, and zero for a deployment (a homelab, typically) that rotates on a leak only. */
const ROTATION_PRESETS = [0, 30, 60, 90, 180, 365];

/**
 * What an administrator decides for every account at once, and what this deployment was started
 * with. Personal preferences (theme, language) are in the profile menu.
 */
export function DeploymentTab() {
  return (
    <>
      <RotationCard />
      <FactsCard />
    </>
  );
}

function RotationCard() {
  const { t, tc } = useI18n();
  const describe = useErrorMessage();
  const toast = useToast();
  const settings = useSettings();
  const update = useUpdateSettings();
  const [draft, setDraft] = useState<number | null>(null);

  if (settings.isError) {
    return (
      <Card title={t('settings.deployment.rotation.title')}>
        <ErrorState message={describe(settings.error)} onRetry={() => void settings.refetch()} retrying={settings.isFetching} />
      </Card>
    );
  }
  if (settings.isPending) {
    return (
      <Card title={t('settings.deployment.rotation.title')}>
        <SkeletonLines lines={2} />
      </Card>
    );
  }

  const stored = settings.data.keyRotationDays;
  const value = draft ?? stored;
  // A value written over the API rather than from here is still shown as what it is.
  const presets = ROTATION_PRESETS.includes(stored) ? ROTATION_PRESETS : [...ROTATION_PRESETS, stored].sort((a, b) => a - b);

  return (
    <Card title={t('settings.deployment.rotation.title')}>
      <form
        className="stack"
        onSubmit={(event) => {
          event.preventDefault();
          update.mutate(
            { keyRotationDays: value },
            {
              onSuccess: () => {
                setDraft(null);
                toast.success(t('settings.deployment.rotation.saved'));
              },
              onError: (error) => toast.error(describe(error)),
            },
          );
        }}
      >
        <Field label={t('settings.deployment.rotation.label')} help={t('settings.deployment.rotation.help')} className="w-80 max-w-full">
          <Select
            value={String(value)}
            onChange={(event) => setDraft(Number(event.target.value))}
            options={presets.map((days) => ({
              value: String(days),
              label: days === 0 ? t('settings.deployment.rotation.never') : tc('settings.deployment.rotation.days', days),
            }))}
          />
        </Field>
        <div>
          <Button type="submit" variant="primary" disabled={value === stored} loading={update.isPending}>
            {t('common.action.save')}
          </Button>
        </div>
      </form>
    </Card>
  );
}

/** Read-only: these are set where Janus is started, and shown here so nobody has to go and look. */
function FactsCard() {
  const { t, formatDateTime } = useI18n();
  const settings = useSettings();
  const mcp = useMcpServer();
  const callback = useOAuthCallback();
  const capabilities = useProviderCapabilities();

  const waiting = <Skeleton className="h-5 w-40" />;
  const address = (value: string | undefined, pending: boolean) => (pending ? waiting : value ? <span className="t-code">{value}</span> : null);

  return (
    <Card title={t('settings.deployment.facts.title')}>
      <DefinitionList
        items={[
          { term: t('settings.deployment.facts.gateway'), value: <span className="t-code">{`${window.location.origin}/gateway`}</span> },
          { term: t('settings.deployment.facts.mcp'), value: address(mcp.data?.url, mcp.isPending) },
          {
            term: t('settings.deployment.facts.callback'),
            value: callback.isPending ? (
              waiting
            ) : callback.data ? (
              <span className="flex flex-wrap items-center gap-2">
                <span className="t-code">{callback.data.url}</span>
                {!callback.data.configured && <Badge tone="warning">{t('settings.deployment.facts.callbackUnset')}</Badge>}
              </span>
            ) : null,
          },
          {
            term: t('settings.deployment.facts.lan'),
            value: capabilities.isPending
              ? waiting
              : capabilities.data
                ? t(capabilities.data.privateDestinations ? 'settings.deployment.facts.allowed' : 'settings.deployment.facts.refused')
                : null,
          },
          {
            term: t('settings.deployment.facts.updated'),
            value: settings.isPending ? waiting : settings.data ? <span className="t-num">{formatDateTime(settings.data.updatedAt)}</span> : null,
          },
        ]}
      />
    </Card>
  );
}
