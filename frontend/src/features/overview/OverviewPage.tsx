import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** Overview: 4 KPIs, the "To do" table (lib/todo.ts), the brand-new-instance empty state. Phase-1 stub: routed, to be built by its owner (see REDESIGN.md). */
export function OverviewPage(_props: PageProps) {
  const { t } = useI18n();
  return (
    <Page>
      <PageHeader title={t('overview.title')} />
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}
