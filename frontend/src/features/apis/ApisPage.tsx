import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** The list of APIs the account can use, catalogue included. Phase-1 stub: routed, to be built by its owner (see REDESIGN.md). */
export function ApisPage(_props: PageProps) {
  const { t } = useI18n();
  return (
    <Page>
      <PageHeader title={t('apis.title')} />
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}
