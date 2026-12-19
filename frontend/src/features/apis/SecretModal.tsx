import { useId, useState, type FormEvent } from 'react';

import { useCreateCredential, useUpdateCredential } from '../../api';
import { Button, Field, Input, Modal, Note, SecretField, useToast } from '../../components';
import { useSecretInput } from '../../hooks/useSecretInput';
import { useI18n } from '../../i18n';
import { credentialInputFor, type Api } from '../../lib/domain';
import { useErrorMessage } from '../../lib/errors';
import { NOTICE_DAYS, fromDateInput, toDateInput } from '../../lib/expiry';

import { signInNeedsClient } from './apiDraft';
import { holdsSecret, secretLabel, secretPlaceholder } from './secretWords';

/**
 * The one place a secret is typed for an API that exists: adding the first one from the list or the
 * API page, and replacing it later. The value is never held in render state and never comes back.
 */
export function SecretModal({ api, onClose }: { api: Api | null; onClose: () => void }) {
  if (!api) return null;
  return <Mounted api={api} onClose={onClose} />;
}

function Mounted({ api, onClose }: { api: Api; onClose: () => void }) {
  const { t } = useI18n();
  const toast = useToast();
  const describe = useErrorMessage();
  const create = useCreateCredential();
  const update = useUpdateCredential();
  const formId = useId();
  const secret = useSecretInput();
  const signInClient = useSecretInput();
  const { provider, credential } = api;
  const replacing = holdsSecret(api);
  const [expiresAt, setExpiresAt] = useState(() => toDateInput(credential?.expiresAt));
  const [error, setError] = useState('');
  const pending = create.isPending || update.isPending;
  const needsClient = signInNeedsClient(provider);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!replacing && !secret.filled) {
      setError(t('apis.secret.required'));
      return;
    }
    setError('');
    const base = credentialInputFor(provider, secret.filled ? secret.read() : null, fromDateInput(expiresAt));
    const input = signInClient.filled ? { ...base, connectionSecret: signInClient.read() } : base;
    try {
      if (credential) {
        // The record keeps its name and whether it is paused; only what was typed changes.
        await update.mutateAsync({ id: credential.id, input: { ...input, name: credential.name, enabled: credential.enabled } });
      } else {
        await create.mutateAsync(input);
      }
      secret.clear();
      signInClient.clear();
      toast.success(t('apis.secret.saved'));
      onClose();
    } catch (x) {
      setError(describe(x));
    }
  }

  return (
    <Modal
      open
      onClose={onClose}
      title={t(replacing ? 'apis.secret.replaceTitle' : 'apis.secret.addTitle', { name: provider.name })}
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
      <form id={formId} noValidate onSubmit={(event) => void submit(event)} className="flex flex-col gap-4">
        <SecretField
          label={t(secretLabel(provider.authType))}
          optional={replacing}
          help={replacing ? t('apis.secret.keepHelp') : t('common.secret.hidden')}
          placeholder={secretPlaceholder(provider.authType)}
          {...secret.field}
        />
        <Field label={t('apis.secret.expires')} optional help={t('apis.secret.expiresHelp', { days: NOTICE_DAYS })}>
          <Input type="date" value={expiresAt} onChange={(e) => setExpiresAt(e.target.value)} />
        </Field>
        {needsClient && (
          <SecretField
            label={t('apis.secret.signInClient')}
            optional
            help={t('apis.secret.signInClientHelp', { name: provider.name })}
            placeholder="client_id:client_secret"
            {...signInClient.field}
          />
        )}
        {error && <Note tone="danger">{error}</Note>}
      </form>
    </Modal>
  );
}
