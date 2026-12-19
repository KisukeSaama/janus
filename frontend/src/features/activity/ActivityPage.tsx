import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** Calls through the gateway, and the administration journal as a second tab. Phase-1 stub: routed, to be built by its owner (see REDESIGN.md). */
export function ActivityPage(_props: PageProps) {
  const { t } = useI18n();
  return (
    <Page>
      <PageHeader title={t('activity.title')} />
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}
