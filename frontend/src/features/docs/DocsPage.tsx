import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** The guide, in read mode. Phase-1 stub: routed, to be built by its owner (see REDESIGN.md). */
export function DocsPage(_props: PageProps) {
  const { t } = useI18n();
  return (
    <Page>
      <PageHeader title={t('docs.title')} />
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}
