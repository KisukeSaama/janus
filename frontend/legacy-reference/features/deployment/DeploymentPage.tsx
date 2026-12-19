import { useState } from 'react';

import { useSettings, useUpdateSettings } from '../../api';
import { FormLayout, Notice, PageHead, SelectField, SkeletonRows } from '../../components';
import { useI18n } from '../../i18n';
import { useErrorMessage } from '../../lib/errors';

/** The usual cadences, and zero for a deployment (a homelab, typically) that rotates on a leak only. */
const ROTATION_PRESETS = [0, 30, 60, 90, 180, 365];

/**
 * What an administrator decides for every account at once. Personal preferences (theme, language)
 * stay in the settings menu; this page holds what changes what the console tells everybody.
 */
export function DeploymentPage() {
  const { t, tc } = useI18n();
  const describe = useErrorMessage();
  const settings = useSettings();
  const update = useUpdateSettings();

  const [draft, setDraft] = useState<number | null>(null);
  const [error, setError] = useState('');
  const [saved, setSaved] = useState(false);

  const stored = settings.data?.keyRotationDays;
  const value = draft ?? stored ?? 90;
  // A value written over the API rather than from here is still shown as what it is.
  const presets =
    stored === undefined || ROTATION_PRESETS.includes(stored)
      ? ROTATION_PRESETS
      : [...ROTATION_PRESETS, stored].sort((a, b) => a - b);
  const options = presets.map((days) => ({
    value: String(days),
    label: days === 0 ? t('deployment.never') : tc('deployment.days', days),
  }));

  async function save() {
    setError('');
    setSaved(false);
    try {
      await update.mutateAsync({ keyRotationDays: value });
      setDraft(null);
      setSaved(true);
    } catch (e) {
      setError(describe(e));
    }
  }

  return (
    <>
      <PageHead section={t('nav.administration')} title={t('deployment.title')} intro={t('deployment.intro')} />
      {settings.isError && <Notice>{describe(settings.error)}</Notice>}
      {settings.isPending ? (
        <SkeletonRows rows={1} cols={1} />
      ) : (
        <div className="max-w-md">
          <FormLayout
            onSubmit={save}
            submitLabel={saved && draft === null ? t('deployment.saved') : t('common.saveChanges')}
            submitDisabled={value === stored}
            error={error}
          >
            <SelectField
              label={t('deployment.rotationLabel')}
              hint={t('deployment.rotationHint')}
              options={options}
              value={String(value)}
              onChange={(event) => {
                setSaved(false);
                setDraft(Number(event.target.value));
              }}
            />
          </FormLayout>
        </div>
      )}
    </>
  );
}
