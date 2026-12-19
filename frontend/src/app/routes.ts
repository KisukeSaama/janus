import { useCallback, useSyncExternalStore } from 'react';

import type { MessageKey } from '../i18n';

/**
 * Where you are, in the address bar.
 *
 * The console used to hold its position in component state, which meant a page could not be linked
 * to, reloaded, or reached with the back button. Seven destinations do not justify a routing library,
 * so this is the History API with a parser: one place that knows the shape of every URL.
 */

export type Page =
  | 'dashboard'
  | 'activity'
  | 'applications'
  | 'credentials'
  | 'accounts'
  | 'deployment'
  | 'documentation'
  | 'agents';

/** The dashboard carries an optional connection: the record it lists, opened from its list. */
export type Location =
  | { page: Exclude<Page, 'dashboard'> }
  | { page: 'dashboard'; id?: string };

const PATHS: Record<Page, string> = {
  dashboard: '/dashboard',
  activity: '/activity',
  applications: '/registry/applications',
  credentials: '/registry/credentials',
  accounts: '/accounts',
  deployment: '/deployment',
  documentation: '/documentation',
  agents: '/documentation/ai-coding',
};

/** The title a page prints, and the group it belongs to. Both live here so no view invents its own. */
export const PAGE_TITLE: Record<Page, MessageKey> = {
  dashboard: 'dashboard.title',
  activity: 'activity.title',
  applications: 'applications.title',
  credentials: 'credentials.title',
  accounts: 'accounts.title',
  deployment: 'deployment.title',
  documentation: 'docs.title',
  agents: 'agents.title',
};

export const PAGE_SECTION: Record<Page, MessageKey> = {
  dashboard: 'nav.console',
  activity: 'nav.console',
  applications: 'nav.registry',
  credentials: 'nav.registry',
  accounts: 'nav.administration',
  deployment: 'nav.administration',
  documentation: 'nav.reference',
  agents: 'nav.reference',
};

/** A connection keeps its own address: it is a record, not a state of the dashboard. */
export function toPath(location: Location): string {
  if (location.page === 'dashboard' && location.id) return `/connections/${location.id}`;
  return PATHS[location.page];
}

/** Anything unrecognised lands on the console's home rather than on a blank page. */
export function parsePath(pathname: string): Location {
  const segments = pathname.split('/').filter(Boolean);
  if (segments[0] === 'dashboard') return { page: 'dashboard' };
  // `/connections` was the home before the dashboard was; on its own it now names the section of one.
  if (segments[0] === 'connections') return { page: 'dashboard', id: segments[1] };
  if (segments[0] === 'activity') return { page: 'activity' };
  if (segments[0] === 'accounts') return { page: 'accounts' };
  if (segments[0] === 'deployment') return { page: 'deployment' };
  if (segments[0] === 'documentation') {
    // `/documentation/mcp` was a page of its own; the assistant is now the second half of AI coding.
    if (segments[1] === 'ai-coding' || segments[1] === 'mcp') return { page: 'agents' };
    return { page: 'documentation' };
  }
  if (segments[0] === 'registry') {
    const page = segments[1];
    if (page === 'applications' || page === 'credentials') return { page };
    // `/registry/providers` and `/registry/grants` were pages of their own. A destination is now read
    // and edited on the connection that uses it, so an old bookmark lands on the list of those.
  }
  return { page: 'dashboard' };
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

/** Snapshot has to be referentially stable, so the raw pathname is the store and parsing happens after. */
const snapshot = () => window.location.pathname;

/**
 * Where an MCP client's authorization request lands. Deliberately not a `Page`: it is not a place in
 * the console but a question put to whoever is signed in, answered once, after which the browser
 * leaves for the client that asked. It is recognised above the console, before any rail is drawn.
 */
export const CONSENT_PATH = '/mcp/authorize';

/**
 * Where an assistant's link for a secret leads. Not pre-authenticated and carrying no token: the
 * address names the credential and nothing else, and only its owner, signed in, can do anything
 * with it.
 */
export const providePath = (credentialId: string) => `/credentials/${encodeURIComponent(credentialId)}/provide`;

/** Where a service starting up sends a person to approve its key, with or without its user code. */
export const ENROLL_PATH = '/enroll';

/**
 * The pages that are questions rather than places, each answered once by whoever is signed in. All
 * of them are recognised above the console, before any rail is drawn, and all of them keep their
 * address through a sign-in, because the sign-in screen does not move it.
 */
export type Standalone = { screen: 'consent' } | { screen: 'provide'; credentialId: string } | { screen: 'enroll' };

export function parseStandalone(pathname: string): Standalone | null {
  if (pathname === CONSENT_PATH) return { screen: 'consent' };
  if (pathname === ENROLL_PATH || pathname === `${ENROLL_PATH}/`) return { screen: 'enroll' };
  const segments = pathname.split('/').filter(Boolean);
  if (segments.length === 3 && segments[0] === 'credentials' && segments[2] === 'provide') {
    // A malformed escape is not an identifier; the page says the request does not exist.
    let credentialId = segments[1];
    try {
      credentialId = decodeURIComponent(credentialId);
    } catch {
      // Left as typed.
    }
    return { screen: 'provide', credentialId };
  }
  return null;
}

/**
 * Moves to an address outside the console's own destinations, such as a standalone page opened from
 * a list, without reloading the page. The query string is the caller's to include.
 */
export function openPath(path: string, options?: { replace?: boolean }) {
  window.history[options?.replace ? 'replaceState' : 'pushState'](null, '', path);
  for (const notify of listeners) notify();
}

/**
 * Leaves the console for another site altogether: the one navigation that is not the console's own.
 * A function of its own so that it is the one place a test stands in for, since a browser's
 * `location` cannot be replaced from a script.
 */
export function leaveFor(url: string) {
  window.location.assign(url);
}

/** The raw address, for the one decision taken above the console: whether this is the consent screen. */
export function usePathname(): string {
  return useSyncExternalStore(subscribe, snapshot, () => '/');
}

export function useLocation(): [Location, (to: Location, options?: { replace?: boolean }) => void] {
  const pathname = usePathname();

  const navigate = useCallback((to: Location, options?: { replace?: boolean }) => {
    const path = toPath(to);
    if (path === window.location.pathname) return;
    window.history[options?.replace ? 'replaceState' : 'pushState'](null, '', path);
    // pushState does not fire popstate; the store is told by hand.
    for (const notify of listeners) notify();
  }, []);

  return [parsePath(pathname), navigate];
}
