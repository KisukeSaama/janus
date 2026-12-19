import { Button, CopyField, Modal, Note } from '../../components';
import { useI18n } from '../../i18n';

import { Labelled } from './parts';

export type IssuedKey = { serviceId: string; serviceName: string; apiKey: string };

/**
 * The one moment a key is on screen: right after a service is created or its key rotated. Closing
 * it is the end of that moment; nothing in the console can show the value again.
 */
export function KeyModal({ issued, onClose }: { issued: IssuedKey | null; onClose: () => void }) {
  const { t } = useI18n();
  return (
    <Modal
      open={issued !== null}
      onClose={onClose}
      title={t('services.key.shownTitle', { name: issued?.serviceName ?? '' })}
      footer={
        <Button variant="primary" onClick={onClose} data-autofocus="">
          {t('common.action.done')}
        </Button>
      }
    >
      {issued && (
        <>
          <Note tone="warning" role="note">
            {t('services.key.shownOnce')}
          </Note>
          <Labelled label={t('services.key.keyHeader')}>
            <CopyField value={issued.apiKey} copyLabel={t('services.key.copyKey')} />
          </Labelled>
          <Labelled label={t('services.key.idHeader')}>
            <CopyField value={issued.serviceId} copyLabel={t('services.key.copyId')} />
          </Labelled>
        </>
      )}
    </Modal>
  );
}
