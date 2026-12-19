import { useEffect } from 'react';

import { navigate, paths, settingsTabsFor, type SettingsTab } from '../../app/routes';
import type { PageProps } from '../../app/types';
import { Card, Page, PageHeader, SkeletonLines, tabId, Tabs } from '../../components';
import { useI18n } from '../../i18n';

/**
 * Settings: Accounts, Assistants, Deployment. The tab is in the address; a tab the account may not
 * open is never drawn, and its address leads to the first one it may.
 * Phase-1 stub: the tab strip works, the panels are to be built by their owner (see REDESIGN.md).
 */
export function SettingsPage({ identity, tab }: PageProps & { tab: SettingsTab }) {
  const { t } = useI18n();
  const allowed = settingsTabsFor(identity.role);
  const current = allowed.includes(tab) ? tab : allowed[0];

  useEffect(() => {
    if (current !== tab) navigate(paths.settings(current), { replace: true });
  }, [current, tab]);

  return (
    <Page>
      <PageHeader title={t('settings.title')} />
      <Tabs
        label={t('settings.title')}
        tabs={allowed.map((id) => ({ id, label: t(`settings.tabs.${id}`) }))}
        value={current}
        onChange={(id) => navigate(paths.settings(id))}
      />
      <div role="tabpanel" aria-labelledby={tabId(current)}>
        <Card>
          <SkeletonLines />
        </Card>
      </div>
    </Page>
  );
}
