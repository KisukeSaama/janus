import { Bell } from 'lucide-react';

import { IconButton, Popover, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/**
 * The bell in every page header, and the popover it opens. The shell mounts it once, through the
 * header slot. Phase-1 stub: the feed is to be built by its owner (see REDESIGN.md).
 */
export function NotificationsMenu() {
  const { t } = useI18n();
  return (
    <Popover
      label={t('common.notifications.label')}
      align="end"
      trigger={(props) => <IconButton icon={Bell} label={t('common.notifications.label')} variant="secondary" {...props} />}
    >
      {() => (
        <div className="w-80 p-4">
          <SkeletonLines />
        </div>
      )}
    </Popover>
  );
}
