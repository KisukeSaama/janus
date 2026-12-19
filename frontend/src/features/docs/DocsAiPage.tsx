import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** AI coding: JANUS.md generation and the assistant connection. Phase-1 stub: routed, to be built by its owner (see REDESIGN.md). */
export function DocsAiPage(_props: PageProps) {
  const { t } = useI18n();
  return (
    <Page>
      <PageHeader title={t('docs.aiTitle')} />
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}
