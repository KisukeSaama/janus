import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** The list of services. Phase-1 stub: routed, to be built by its owner (see REDESIGN.md). */
export function ServicesPage(_props: PageProps) {
  const { t } = useI18n();
  return (
    <Page>
      <PageHeader title={t('services.title')} />
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}
