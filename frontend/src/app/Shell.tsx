import { useState, type ReactNode } from 'react';
import { Activity, BookOpen, LayoutDashboard, LogOut, Menu as MenuIcon, Plug, Server, Settings, X, type LucideIcon } from 'lucide-react';

import { useSignOut, type Identity } from '../api';
import { IconButton, Link, Popover } from '../components';
import { useI18n, type MessageKey } from '../i18n';

import { Brand } from './Brand';
import { Preferences } from './Preferences';
import { paths, settingsTabsFor, usePathname, type Route } from './routes';
import { ActingBanner, WorkspaceSwitcher } from './Workspace';

type NavEntry = { id: string; label: MessageKey; icon: LucideIcon; to: string; pages: Route['page'][] };

const NAV_ICON = 18;

/** The four places of the console, in the order of the brief. Fewer than eight, so a sidebar. */
const MAIN: NavEntry[] = [
  { id: 'overview', label: 'common.nav.overview', icon: LayoutDashboard, to: paths.overview, pages: ['overview', 'setup'] },
  { id: 'services', label: 'common.nav.services', icon: Server, to: paths.services, pages: ['services', 'service', 'legacyAccess'] },
  { id: 'apis', label: 'common.nav.apis', icon: Plug, to: paths.apis, pages: ['apis', 'api'] },
  { id: 'activity', label: 'common.nav.activity', icon: Activity, to: paths.activity(), pages: ['activity'] },
];

const initials = (name: string) =>
  name
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((part) => part[0]?.toUpperCase())
    .join('');

/**
 * The frame of every console page: a 220px sidebar and the content. Under 900px the sidebar becomes
 * a top bar with a menu button, and the navigation opens over the page.
 */
export function Shell({ identity, route, children }: { identity: Identity; route: Route; children: ReactNode }) {
  const { t } = useI18n();
  const signOut = useSignOut();
  const pathname = usePathname();
  // The menu is open "at" an address, so arriving anywhere else closes it without an effect.
  const [openAt, setOpenAt] = useState<string | null>(null);
  const menuOpen = openAt === pathname;

  const tabs = settingsTabsFor(identity);
  const bottom: NavEntry[] = [
    // Nothing in Settings belongs to a workspace someone else lent: it is hidden while acting.
    ...(tabs.length ? [{ id: 'settings', label: 'common.nav.settings' as const, icon: Settings, to: paths.settings(tabs[0]), pages: ['settings' as const] }] : []),
    { id: 'docs', label: 'common.nav.docs', icon: BookOpen, to: paths.docs, pages: ['docs', 'docsAi'] },
  ];

  const item = (entry: NavEntry) => (
    <Link key={entry.id} to={entry.to} className="nav-item" onClick={() => setOpenAt(null)} aria-current={entry.pages.includes(route.page) ? 'page' : undefined}>
      <entry.icon size={NAV_ICON} strokeWidth={1.5} aria-hidden="true" />
      {t(entry.label)}
    </Link>
  );

  return (
    <div className="shell">
      <div className="topbar">
        <Brand />
        <IconButton
          icon={menuOpen ? X : MenuIcon}
          label={menuOpen ? t('common.nav.closeMenu') : t('common.nav.openMenu')}
          aria-expanded={menuOpen}
          aria-controls="sidebar"
          onClick={() => setOpenAt(menuOpen ? null : pathname)}
        />
      </div>

      <aside id="sidebar" className="sidebar" data-open={menuOpen ? '' : undefined}>
        <div className="sidebar-logo">
          <Brand />
        </div>
        <WorkspaceSwitcher identity={identity} />
        <nav className="nav" aria-label={t('common.nav.label')}>
          {MAIN.map(item)}
        </nav>
        <div className="nav nav-bottom">{bottom.map(item)}</div>
        <div className="profile">
          <Popover
            label={t('common.profile.preferences')}
            trigger={(props) => (
              <button type="button" className="profile-button" {...props} aria-label={`${identity.displayName}, ${t('common.profile.menu')}`}>
                <span className="profile-initials" aria-hidden="true">
                  {initials(identity.displayName || identity.username)}
                </span>
                <span className="profile-text">
                  <span className="t-strong">{identity.displayName}</span>
                  <span className="t-meta">{t(`common.role.${identity.role}`)}</span>
                </span>
              </button>
            )}
          >
            {() => <Preferences />}
          </Popover>
          <IconButton
            icon={LogOut}
            label={t('common.profile.signOut')}
            loading={signOut.isPending}
            onClick={() => void signOut.mutateAsync().catch(() => undefined)}
          />
        </div>
      </aside>

      <main className="content" id="content">
        <ActingBanner identity={identity} />
        {children}
      </main>
    </div>
  );
}
