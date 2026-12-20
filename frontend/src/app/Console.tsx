import { lazy, Suspense, useEffect } from 'react';

import { useGrants, type Identity } from '../api';
import { Card, Page, PageHeaderSlotProvider, SkeletonLines } from '../components';
import { ActivityPage } from '../features/activity/ActivityPage';
import { ApiDetailPage } from '../features/apis/ApiDetailPage';
import { ApisPage } from '../features/apis/ApisPage';
import { NotificationsMenu } from '../features/notifications/NotificationsMenu';
import { OverviewPage } from '../features/overview/OverviewPage';
import { ServiceDetailPage } from '../features/services/ServiceDetailPage';
import { ServicesPage } from '../features/services/ServicesPage';
import { SettingsPage } from '../features/settings/SettingsPage';
import { SetupPage } from '../features/setup/SetupPage';

import { navigate, parseRoute, paths, redirectFor, usePathname, type Route } from './routes';
import { Shell } from './Shell';
import { asMember } from './types';

// Read rarely, and long: neither belongs in the first bundle.
const DocsPage = lazy(() => import('../features/docs/DocsPage').then((m) => ({ default: m.DocsPage })));
const DocsAiPage = lazy(() => import('../features/docs/DocsAiPage').then((m) => ({ default: m.DocsAiPage })));
// Development only. The condition is static, so a production build drops the import altogether.
const KitPage = import.meta.env.DEV ? lazy(() => import('../features/kit/KitPage').then((m) => ({ default: m.KitPage }))) : null;

/** The console proper: the shell, and the one page the address names. */
export function Console({ identity }: { identity: Identity }) {
  const pathname = usePathname();
  const route = parseRoute(pathname);

  // An address that names no page (an old bookmark, a typo, `/`) is replaced by one that does.
  useEffect(() => {
    if (!route) navigate(redirectFor(pathname), { replace: true });
  }, [route, pathname]);

  if (!route) return null;

  return (
    <PageHeaderSlotProvider slot={<NotificationsMenu />}>
      <Shell identity={identity} route={route}>
        {/* Keyed on the workspace, so switching starts every page from nothing. */}
        <Suspense key={identity.actingFor?.id ?? identity.id} fallback={<PageFallback />}>
          {render(route, asMember(identity))}
        </Suspense>
      </Shell>
    </PageHeaderSlotProvider>
  );
}

function render(route: Route, identity: Identity) {
  switch (route.page) {
    case 'overview':
      return <OverviewPage identity={identity} />;
    case 'setup':
      return <SetupPage identity={identity} />;
    case 'services':
      return <ServicesPage identity={identity} />;
    case 'service':
      // Keyed, so moving from one record to another starts from a clean page.
      return <ServiceDetailPage key={route.id} identity={identity} id={route.id} />;
    case 'apis':
      return <ApisPage identity={identity} />;
    case 'api':
      return <ApiDetailPage key={route.id} identity={identity} id={route.id} />;
    case 'activity':
      return <ActivityPage identity={identity} />;
    case 'settings':
      return <SettingsPage identity={identity} tab={route.tab} />;
    case 'docs':
      return <DocsPage identity={identity} />;
    case 'docsAi':
      return <DocsAiPage identity={identity} />;
    case 'kit':
      return KitPage ? <KitPage /> : null;
    case 'legacyAccess':
      return <LegacyAccess id={route.id} />;
  }
}

function PageFallback() {
  return (
    <Page>
      <Card>
        <SkeletonLines />
      </Card>
    </Page>
  );
}

/**
 * `/connections/:id` was the address of one access in the previous console. It now lives on its
 * service's page, so the address resolves there; an access that no longer exists leads to the list.
 */
function LegacyAccess({ id }: { id: string }) {
  const grants = useGrants();

  useEffect(() => {
    if (grants.isPending) return;
    const access = grants.data?.find((grant) => grant.id === id);
    navigate(access ? paths.service(access.applicationId) : paths.services, { replace: true });
  }, [grants.isPending, grants.data, id]);

  return <PageFallback />;
}
