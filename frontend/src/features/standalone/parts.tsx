import type { ReactNode } from 'react';

import { navigate, paths } from '../../app/routes';
import { StandaloneTitle } from '../../app/StandaloneLayout';
import { Button, SkeletonLines } from '../../components';
import { useI18n } from '../../i18n';

/** The end of the road, said plainly, with the one way out that leads somewhere. */
export function DeadEnd({ title, body, next }: { title: string; body: string; next?: string }) {
  const { t } = useI18n();
  return (
    <>
      <StandaloneTitle>{title}</StandaloneTitle>
      <p className="t-muted">{body}</p>
      {next && <p className="t-muted">{next}</p>}
      <Button block onClick={() => navigate(paths.overview, { replace: true })}>
        {t('standalone.openConsole')}
      </Button>
    </>
  );
}

/** A loading state at roughly the height of what replaces it. */
export function Loading({ label }: { label: string }) {
  return <SkeletonLines lines={5} label={label} />;
}

/** A short list of what something allows. */
export function Points({ children }: { children: ReactNode }) {
  return <ul className="list-disc space-y-1 pl-4 t-muted">{children}</ul>;
}

/** A titled group inside the card. */
export function Group({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-2 border-t border-border pt-4" aria-label={title}>
      <h2 className="t-section">{title}</h2>
      {children}
    </section>
  );
}
