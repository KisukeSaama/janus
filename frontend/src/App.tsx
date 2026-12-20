import { lazy, Suspense, useEffect, useState } from 'react';
import { MutationCache, QueryCache, QueryClient, QueryClientProvider } from '@tanstack/react-query';

import { keys, resetWorkspace, useActAs, useSession, useWorkspaces, type Identity } from './api';
import { Console } from './app/Console';
import { parseStandalone, usePathname } from './app/routes';
import { ToastProvider } from './components';
import { SignInPage } from './features/standalone/SignInPage';
import { isAuthError, isDelegationEnded } from './lib/errors';

// Reached only from another program's link, so none of them is in the first bundle.
const ConsentPage = lazy(() => import('./features/standalone/ConsentPage').then((m) => ({ default: m.ConsentPage })));
const ProvidePage = lazy(() => import('./features/standalone/ProvidePage').then((m) => ({ default: m.ProvidePage })));
const EnrollPage = lazy(() => import('./features/standalone/EnrollPage').then((m) => ({ default: m.EnrollPage })));

/**
 * One client for the whole console.
 *
 * Retrying is deliberately narrow: a refused password or a rejected record is an answer, not a
 * blip. Refetching when the window regains focus is left on: a console left open on a second
 * monitor should not be showing yesterday's records.
 *
 * A session refused anywhere returns the whole console to the sign-in screen.
 */
function createClient() {
  const handle = (error: unknown) => {
    // The cookie is the server's to invalidate; all the console can do is stop believing in it.
    if (isAuthError(error)) client.setQueryData(keys.session, null);
    // The owner ended the delegation: the server has already returned this session to its own
    // person, and nothing loaded from their workspace may stay on screen.
    if (isDelegationEnded(error)) void resetWorkspace(client);
  };
  const client = new QueryClient({
    queryCache: new QueryCache({ onError: handle }),
    mutationCache: new MutationCache({ onError: handle }),
    defaultOptions: {
      queries: {
        retry: (failureCount, error) => !isAuthError(error) && failureCount < 2,
        refetchOnWindowFocus: true,
      },
      mutations: { retry: false },
    },
  });
  return client;
}

export default function App() {
  const [client] = useState(createClient);

  return (
    <QueryClientProvider client={client}>
      <ToastProvider>
        <Gate />
      </ToastProvider>
    </QueryClientProvider>
  );
}

/**
 * Whether to show the console or the sign-in screen is the answer to one request. The blank first
 * frame is deliberate: a sign-in form that appears for an instant before the session comes back
 * reads as having been signed out.
 *
 * The pages that are questions rather than places are answered here too, above the console rather
 * than inside it. Signing in does not move the address, query string included, so a link opened
 * signed out is the screen that appears the moment the session lands.
 */
function Gate() {
  const session = useSession();
  const pathname = usePathname();

  if (session.isPending) return <main className="standalone" aria-busy="true" />;
  if (!session.data) return <SignInPage />;
  return <SignedIn identity={session.data} pathname={pathname} />;
}

/**
 * A link Janus hands out for a record of somebody's workspace says whose (`?as=`): opened by a
 * person who may act there, the console switches to it first, then shows the page. The parameter
 * is taken out of the address either way, and a workspace this person cannot open changes nothing.
 */
function useLinkedWorkspace(identity: Identity) {
  const [wanted] = useState(() => new URLSearchParams(window.location.search).get('as'));
  const current = identity.actingFor?.id ?? identity.id;
  const pending = Boolean(wanted && wanted !== current);
  const workspaces = useWorkspaces();
  const actAs = useActAs();
  const [settled, setSettled] = useState(!pending);

  useEffect(() => {
    if (!wanted) return;
    const params = new URLSearchParams(window.location.search);
    params.delete('as');
    const query = params.toString();
    window.history.replaceState(null, '', window.location.pathname + (query ? `?${query}` : ''));
  }, [wanted]);

  useEffect(() => {
    if (settled || !wanted || workspaces.isPending || actAs.isPending) return;
    const settle = () => setSettled(true);
    if (wanted === identity.id) actAs.mutate(null, { onSettled: settle });
    else if (workspaces.data?.some((w) => w.id === wanted)) actAs.mutate(wanted, { onSettled: settle });
    else settle();
  }, [settled, wanted, identity.id, workspaces.isPending, workspaces.data, actAs]);

  return settled;
}

function SignedIn({ identity, pathname }: { identity: Identity; pathname: string }) {
  const ready = useLinkedWorkspace(identity);
  if (!ready) return <main className="standalone" aria-busy="true" />;
  const standalone = parseStandalone(pathname);
  if (standalone) {
    return (
      <Suspense fallback={<main className="standalone" aria-busy="true" />}>
        {/* Consenting lets an assistant in as the person themselves, whatever workspace is open. */}
        {standalone.screen === 'consent' && <ConsentPage identity={identity} />}
        {standalone.screen === 'provide' && <ProvidePage identity={identity} credentialId={standalone.credentialId} />}
        {standalone.screen === 'enroll' && <EnrollPage identity={identity} />}
      </Suspense>
    );
  }
  return <Console identity={identity} />;
}
