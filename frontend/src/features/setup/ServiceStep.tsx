import type { Application } from '../../api';
import { Field, Input, Select } from '../../components';
import { useI18n } from '../../i18n';

export type ServiceStepProps = {
  services: Application[];
  /** The id of an existing service, or empty for a new one. */
  choice: string;
  onChoice: (id: string) => void;
  name: string;
  onName: (name: string) => void;
  /** Why the name cannot be used, once "Connect" was pressed. */
  error?: string;
};

/** Step 2: the service that will call the API, one that exists or a new name. */
export function ServiceStep({ services, choice, onChoice, name, onName, error }: ServiceStepProps) {
  const { t } = useI18n();
  return (
    <>
      {services.length > 0 && (
        <Field label={t('setup.service.which')}>
          <Select
            value={choice}
            onChange={(e) => onChoice(e.target.value)}
            options={[{ value: '', label: t('setup.service.create') }, ...services.map((service) => ({ value: service.id, label: service.name }))]}
          />
        </Field>
      )}
      {choice === '' && (
        <Field label={t('setup.service.name')} help={t('setup.service.nameHelp')} error={error}>
          <Input placeholder="orders-api" autoComplete="off" spellCheck={false} value={name} onChange={(e) => onName(e.target.value)} />
        </Field>
      )}
    </>
  );
}
