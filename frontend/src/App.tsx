import { lazy, Suspense, useState } from 'react';
import { MutationCache, QueryCache, QueryClient, QueryClientProvider } from '@tanstack/react-query';

import { keys, useSession } from './api';
import { Console } from './app/Console';
import { parseStandalone, usePathname } from './app/routes';
import { ToastProvider } from './components';
import { SignInPage } from './features/standalone/SignInPage';
import { isAuthError } from './lib/errors';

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
  const standalone = parseStandalone(pathname);
  if (standalone) {
    return (
      <Suspense fallback={<main className="standalone" aria-busy="true" />}>
        {standalone.screen === 'consent' && <ConsentPage identity={session.data} />}
        {standalone.screen === 'provide' && <ProvidePage identity={session.data} credentialId={standalone.credentialId} />}
        {standalone.screen === 'enroll' && <EnrollPage identity={session.data} />}
      </Suspense>
    );
  }
  return <Console identity={session.data} />;
}
