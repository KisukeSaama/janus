import { useMemo, useSyncExternalStore } from 'react';

/**
 * Where you are, in the address bar: the History API with a parser, and one place that knows the
 * shape of every address. No routing library.
 */

export const SETTINGS_TABS = ['accounts', 'delegations', 'assistants', 'deployment'] as const;
export type SettingsTab = (typeof SETTINGS_TABS)[number];

export type Route =
  | { page: 'overview' }
  | { page: 'setup' }
  | { page: 'services' }
  | { page: 'service'; id: string }
  | { page: 'apis' }
  | { page: 'api'; id: string }
  | { page: 'activity' }
  | { page: 'settings'; tab: SettingsTab }
  | { page: 'docs' }
  | { page: 'docsAi' }
  /** Development only: every component of the kit on one page. */
  | { page: 'kit' }
  /** `/connections/:id` of the previous console: resolved to the service of that access. */
  | { page: 'legacyAccess'; id: string };

/** Every address the console links to. Pages never write a path by hand. */
export const paths = {
  overview: '/overview',
  setup: '/setup',
  services: '/services',
  service: (id: string) => `/services/${encodeURIComponent(id)}`,
  apis: '/apis',
  api: (id: string) => `/apis/${encodeURIComponent(id)}`,
  /** Activity, optionally narrowed: `paths.activity({ service: id })`. */
  activity: (filter?: Record<string, string>) => {
    const query = new URLSearchParams(filter).toString();
    return query ? `/activity?${query}` : '/activity';
  },
  settings: (tab: SettingsTab = 'accounts') => `/settings/${tab}`,
  docs: '/docs',
  docsAi: '/docs/ai',
  kit: '/kit',
  /* Standalone pages. The backend hands these addresses out, so they never change. */
  consent: '/mcp/authorize',
  enroll: '/enroll',
  provide: (credentialId: string) => `/credentials/${encodeURIComponent(credentialId)}/provide`,
} as const;

/** Kept under their former names for the code that reads them as constants. */
export const CONSENT_PATH = paths.consent;
export const ENROLL_PATH = paths.enroll;
export const providePath = paths.provide;

function decode(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}

/**
 * The page an address names, or null when it names none: an old address (see `redirectFor`) or a
 * mistyped one, both of which are sent somewhere that exists.
 */
export function parseRoute(pathname: string): Route | null {
  const [first, second, third] = pathname.split('/').filter(Boolean);
  if (third !== undefined) return null;
  switch (first) {
    case 'overview':
      return second ? null : { page: 'overview' };
    case 'setup':
      return second ? null : { page: 'setup' };
    case 'services':
      return second ? { page: 'service', id: decode(second) } : { page: 'services' };
    case 'apis':
      return second ? { page: 'api', id: decode(second) } : { page: 'apis' };
    case 'activity':
      return second ? null : { page: 'activity' };
    case 'settings':
      return (SETTINGS_TABS as readonly string[]).includes(second ?? '') ? { page: 'settings', tab: second as SettingsTab } : null;
    case 'docs':
      if (!second) return { page: 'docs' };
      return second === 'ai' ? { page: 'docsAi' } : null;
    case 'kit':
      return import.meta.env.DEV && !second ? { page: 'kit' } : null;
    case 'connections':
      return second ? { page: 'legacyAccess', id: decode(second) } : null;
    default:
      return null;
  }
}

/**
 * Where an address that is not a page leads: every address of the previous console has a
 * destination here, so a bookmark never lands on nothing, and anything unknown lands on Overview.
 */
export function redirectFor(pathname: string): string {
  const [first, second] = pathname.split('/').filter(Boolean);
  switch (first) {
    case 'services':
      return paths.services;
    case 'apis':
      return paths.apis;
    case 'activity':
      return paths.activity();
    case 'settings':
    case 'accounts':
      return paths.settings('accounts');
    case 'deployment':
      return paths.settings('deployment');
    case 'docs':
      return paths.docs;
    case 'documentation':
      return second === 'ai-coding' || second === 'mcp' ? paths.docsAi : paths.docs;
    case 'registry':
      if (second === 'applications') return paths.services;
      // Credentials, and the providers and grants pages before them, are all the APIs list now.
      return second === 'credentials' || second === 'providers' ? paths.apis : paths.services;
    case 'connections':
      return paths.services;
    default:
      // `/`, `/dashboard`, and anything unknown.
      return paths.overview;
  }
}

/* ── Standalone pages: questions answered once, outside the shell ──────── */

export type Standalone = { screen: 'consent' } | { screen: 'provide'; credentialId: string } | { screen: 'enroll' };

export function parseStandalone(pathname: string): Standalone | null {
  if (pathname === paths.consent) return { screen: 'consent' };
  if (pathname === paths.enroll || pathname === `${paths.enroll}/`) return { screen: 'enroll' };
  const segments = pathname.split('/').filter(Boolean);
  if (segments.length === 3 && segments[0] === 'credentials' && segments[2] === 'provide') {
    // A malformed escape is not an identifier; the page says the request does not exist.
    return { screen: 'provide', credentialId: decode(segments[1]) };
  }
  return null;
}

/* ── Reading and writing the address ───────────────────────────────────── */

const listeners = new Set<() => void>();

function subscribe(notify: () => void) {
  listeners.add(notify);
  window.addEventListener('popstate', notify);
  return () => {
    listeners.delete(notify);
    window.removeEventListener('popstate', notify);
  };
}

/** Moves to an address of the console without reloading. The query string is the caller's to include. */
export function navigate(path: string, options?: { replace?: boolean }) {
  if (path === window.location.pathname + window.location.search) return;
  window.history[options?.replace ? 'replaceState' : 'pushState'](null, '', path);
  // pushState does not fire popstate; the store is told by hand.
  for (const notify of listeners) notify();
}

/**
 * Leaves the console for another site altogether. A function of its own so that it is the one place
 * a test stands in for, since a browser's `location` cannot be replaced from a script.
 */
export function leaveFor(url: string) {
  window.location.assign(url);
}

export function usePathname(): string {
  return useSyncExternalStore(
    subscribe,
    () => window.location.pathname,
    () => '/',
  );
}

/** The query string, parsed. Stable between renders while the address does not change. */
export function useSearchParams(): URLSearchParams {
  const search = useSyncExternalStore(
    subscribe,
    () => window.location.search,
    () => '',
  );
  return useMemo(() => new URLSearchParams(search), [search]);
}

/** The page the address names, or null while a redirect is on its way. */
export function useRoute(): Route | null {
  return parseRoute(usePathname());
}

/**
 * The Settings tabs an account may open: Accounts and Deployment are an administrator's, and stay
 * so while acting for somebody. Delegated access and Assistants do not: who may enter a workspace
 * and which assistants act for a person are each person's own decisions, made from their own.
 */
export function settingsTabsFor(identity: { role: 'SUPER_ADMIN' | 'ADMIN' | 'USER'; actingFor?: unknown }): SettingsTab[] {
  const own: SettingsTab[] = identity.actingFor ? [] : ['delegations', 'assistants'];
  if (identity.role === 'USER') return own;
  return SETTINGS_TABS.filter((tab) => tab === 'accounts' || tab === 'deployment' || own.includes(tab));
}
