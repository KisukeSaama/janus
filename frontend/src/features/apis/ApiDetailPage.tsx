import { paths } from '../../app/routes';
import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** One API: its secret, its destination, the services allowed, recent activity. Phase-1 stub: routed, to be built by its owner (see REDESIGN.md). */
export function ApiDetailPage(_props: PageProps & { id: string }) {
  const { t } = useI18n();
  return (
    <Page>
      <PageHeader title={t('apis.detailTitle')} back={{ label: t('apis.title'), to: paths.apis }} />
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}
