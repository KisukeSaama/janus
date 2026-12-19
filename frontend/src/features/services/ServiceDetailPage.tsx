import { paths } from '../../app/routes';
import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** One service: the APIs it can call, its key, allowed origins, recent activity. Phase-1 stub: routed, to be built by its owner (see REDESIGN.md). */
export function ServiceDetailPage(_props: PageProps & { id: string }) {
  const { t } = useI18n();
  return (
    <Page>
      <PageHeader title={t('services.detailTitle')} back={{ label: t('services.title'), to: paths.services }} />
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}
