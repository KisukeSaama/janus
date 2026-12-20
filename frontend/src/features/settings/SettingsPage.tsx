import { useEffect } from 'react';

import { navigate, paths, settingsTabsFor, type SettingsTab } from '../../app/routes';
import type { PageProps } from '../../app/types';
import { Page, PageHeader, tabId, Tabs } from '../../components';
import { useI18n } from '../../i18n';

import { AccountsTab } from './AccountsTab';
import { AssistantsTab } from './AssistantsTab';
import { DelegationsTab } from './DelegationsTab';
import { DeploymentTab } from './DeploymentTab';

/**
 * Settings: Accounts, Assistants, Deployment. The tab is in the address; a tab the account may not
 * open is never drawn, and its address leads to the first one it may.
 */
export function SettingsPage({ identity, tab }: PageProps & { tab: SettingsTab }) {
  const { t } = useI18n();
  const allowed = settingsTabsFor(identity);
  const current: SettingsTab | undefined = allowed.includes(tab) ? tab : allowed[0];

  useEffect(() => {
    // Acting for somebody, no tab is this session's to open.
    if (!current) navigate(paths.overview, { replace: true });
    else if (current !== tab) navigate(paths.settings(current), { replace: true });
  }, [current, tab]);

  if (!current) return null;

  return (
    <Page>
      <PageHeader title={t('settings.title')} />
      <Tabs
        label={t('settings.title')}
        tabs={allowed.map((id) => ({ id, label: t(`settings.tabs.${id}`) }))}
        value={current}
        onChange={(id) => navigate(paths.settings(id))}
      />
      <div role="tabpanel" aria-labelledby={tabId(current)} className="section">
        {current === 'accounts' && <AccountsTab identity={identity} />}
        {current === 'delegations' && <DelegationsTab />}
        {current === 'assistants' && <AssistantsTab />}
        {current === 'deployment' && <DeploymentTab identity={identity} />}
      </div>
    </Page>
  );
}
