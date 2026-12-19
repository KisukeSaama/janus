import { Drawer, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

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

/** Phase-1 stub: the contract above is what the Service and API pages build against. */
export function AccessPanel({ open, onClose }: AccessPanelProps) {
  const { t } = useI18n();
  return (
    <Drawer open={open} onClose={onClose} title={t('access.title')}>
      <SkeletonLines />
    </Drawer>
  );
}
