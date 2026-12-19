import { useState } from 'react';
import { Pause, Play, SlidersHorizontal, Trash2 } from 'lucide-react';

import { useDeleteGrant, useUpdateGrant, type Grant, type GrantInput } from '../../api';
import { ConfirmDialog, type MenuItem, useToast } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';
import { AccessPanel } from '../access/AccessPanel';

/**
 * The whole record of an access, as a write must state it: the endpoint replaces rather than
 * patches, so pausing one without repeating its limits would quietly lift them.
 */
export function accessInput(grant: Grant, changes: Partial<GrantInput> = {}): GrantInput {
  return {
    applicationId: grant.applicationId,
    providerId: grant.providerId,
    credentialId: grant.credentialId,
    enabled: grant.enabled,
    rateLimitPerMinute: grant.rateLimitPerMinute,
    rateLimitBurst: grant.rateLimitBurst,
    pathPrefix: grant.pathPrefix ?? null,
    methods: grant.methods,
    allowAccountIdentity: grant.allowAccountIdentity,
    graphqlOperations: grant.graphqlOperations ?? [],
    graphqlRootFields: grant.graphqlRootFields ?? [],
    ...changes,
  };
}

/**
 * What a row of accesses can do, the same on a Service page and on an API page: open the one panel
 * that gives or edits an access, pause or resume one, remove one after a confirmation.
 */
export function useAccessActions(scope: { serviceId?: string; apiId?: string }) {
  const { t } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();
  const update = useUpdateGrant();
  const remove = useDeleteGrant();
  const [panel, setPanel] = useState<{ accessId?: string } | null>(null);
  const [removing, setRemoving] = useState<Grant | null>(null);
  const [error, setError] = useState('');

  async function toggle(grant: Grant) {
    try {
      await update.mutateAsync({ id: grant.id, input: accessInput(grant, { enabled: !grant.enabled }) });
      toast.success(grant.enabled ? t('services.access.paused') : t('services.access.resumed'));
    } catch (x) {
      toast.error(describe(x));
    }
  }

  async function confirmRemove() {
    if (!removing) return;
    setError('');
    try {
      await remove.mutateAsync(removing.id);
      setRemoving(null);
      toast.success(t('services.access.removed'));
    } catch (x) {
      setError(describe(x));
    }
  }

  const items = (grant: Grant): MenuItem[] => [
    { id: 'limits', label: t('services.access.editLimits'), icon: SlidersHorizontal, onSelect: () => setPanel({ accessId: grant.id }) },
    grant.enabled
      ? { id: 'pause', label: t('common.action.pause'), icon: Pause, onSelect: () => void toggle(grant) }
      : { id: 'resume', label: t('common.action.resume'), icon: Play, onSelect: () => void toggle(grant) },
    { separator: true, id: 'sep' },
    {
      id: 'remove',
      label: t('common.action.remove'),
      icon: Trash2,
      danger: true,
      onSelect: () => {
        setError('');
        setRemoving(grant);
      },
    },
  ];

  const element = (
    <>
      <AccessPanel open={panel !== null} onClose={() => setPanel(null)} {...scope} accessId={panel?.accessId} />
      <ConfirmDialog
        open={removing !== null}
        title={t('services.access.removeTitle')}
        confirmLabel={t('services.access.removeConfirm')}
        destructive
        pending={remove.isPending}
        error={error}
        onConfirm={() => void confirmRemove()}
        onCancel={() => setRemoving(null)}
      >
        {t('services.access.removeBody', { service: removing?.applicationName ?? '', api: removing?.providerName ?? '' })}
      </ConfirmDialog>
    </>
  );

  return { add: () => setPanel({}), items, element };
}
