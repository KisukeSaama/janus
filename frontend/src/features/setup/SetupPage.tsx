import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** The first-run flow: API, Service, Ready, on one page with a Stepper. Phase-1 stub: routed, to be built by its owner (see REDESIGN.md). */
export function SetupPage(_props: PageProps) {
  const { t } = useI18n();
  return (
    <Page>
      <PageHeader title={t('setup.title')} />
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}
