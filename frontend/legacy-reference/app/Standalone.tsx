import { useEffect, useRef, type ReactNode } from 'react';

import { useSignOut, type Identity } from '../api';
import { Wordmark } from '../components';
import { useI18n } from '../i18n';

import { useLocation } from './routes';
import { SettingsMenu } from './SettingsMenu';

/**
 * The frame of a page that is a question rather than a place.
 *
 * Three screens are reached from outside the console — an assistant asking to act as somebody, an
 * assistant asking for a secret, a service asking for its key — and each is answered once by
 * whoever is signed in. They stand alone, like the sign-in screen: a rail offering seven other
 * places to go has no business beside a decision somebody arrived at from another program.
 */
export function Frame({ identity, tagline, children }: { identity: Identity; tagline: string; children: ReactNode }) {
  const { t } = useI18n();
  const signOut = useSignOut();

  return (
    <main className="grid min-h-svh place-items-center px-5 pb-[8vh] pt-8">
      <div className="w-full max-w-[34rem]">
        <div className="mb-6 flex flex-wrap items-center justify-between gap-3">
          <Wordmark />
          <div className="flex items-center gap-2">
            <span className="stamp text-text-3">{tagline}</span>
            <SettingsMenu />
          </div>
        </div>

        <div className="panel px-5 py-5 md:px-6 md:py-6">{children}</div>

        {/*
         * Who is about to answer, and the way to become somebody else first. Signing out does not
         * move the address, so the same question is asked again of whoever signs in next.
         */}
        <p className="mt-5 flex flex-wrap items-center justify-center gap-x-2 gap-y-1 text-center text-xs text-text-3">
          <span>{t('standalone.signedInAs', { name: identity.displayName })}</span>
          <span aria-hidden="true">·</span>
          <button
            type="button"
            className="rounded-[3px] underline underline-offset-2 transition-colors hover:text-text"
            disabled={signOut.isPending}
            onClick={() => void signOut.mutateAsync().catch(() => undefined)}
          >
            {t('standalone.switch')}
          </button>
        </p>
      </div>
    </main>
  );
}

/** A heading the screen reader lands on, since a page that opens on a question has no field to focus. */
export function Title({ children }: { children: ReactNode }) {
  const ref = useRef<HTMLHeadingElement>(null);
  useEffect(() => ref.current?.focus(), []);
  return (
    <h1 ref={ref} tabIndex={-1} className="text-lg font-semibold tracking-title outline-none">
      {children}
    </h1>
  );
}

/** The end of the road, said plainly, with the one way out that leads somewhere. */
export function DeadEnd({ title, body, next }: { title: string; body: string; next?: string }) {
  const { t } = useI18n();
  const [, navigate] = useLocation();
  return (
    <>
      <Title>{title}</Title>
      <p className="mt-2 text-sm text-text-2">{body}</p>
      {next && <p className="mt-2 text-sm text-text-2">{next}</p>}
      <button
        type="button"
        className="btn btn-secondary mt-6 w-full"
        onClick={() => navigate({ page: 'dashboard' }, { replace: true })}
      >
        {t('standalone.openConsole')}
      </button>
    </>
  );
}

/** A loading state at roughly the height of what replaces it. */
export function Loading({ label }: { label: string }) {
  return (
    <div aria-busy="true" aria-label={label}>
      <div className="skeleton h-6 w-3/4" />
      <div className="skeleton mt-4 h-16" />
      <div className="skeleton mt-4 h-24" />
    </div>
  );
}

/** One line of a list of what something allows, behind the console's square marker. */
export function Item({ children }: { children: ReactNode }) {
  return (
    <li className="flex gap-2.5 text-sm text-text-2">
      <span aria-hidden="true" className="mt-[0.4375rem] h-1.5 w-1.5 shrink-0 bg-line-strong" />
      <span>{children}</span>
    </li>
  );
}

/** A failure stated in the console's one alert style. */
export function Alert({ children }: { children: ReactNode }) {
  return (
    <p role="alert" className="mt-5 rounded-panel border border-bad/40 bg-bad-wash px-3 py-2.5 text-sm">
      {children}
    </p>
  );
}
