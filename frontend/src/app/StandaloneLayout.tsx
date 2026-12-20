import { useEffect, useRef, type ReactNode } from 'react';
import { SlidersHorizontal } from 'lucide-react';

import { useSignOut, type Identity } from '../api';
import { IconButton, Popover } from '../components';
import { useI18n } from '../i18n';

import { Brand } from './Brand';
import { Preferences } from './Preferences';

/**
 * The frame of a page that is a question rather than a place: sign-in, an assistant asking to act
 * as somebody, an assistant asking for a secret, a service asking for its key. One centred card on
 * the canvas, the logo above it, no navigation: a decision somebody arrived at from another program
 * has no business beside six other places to go.
 *
 * With an `identity` it says who is about to answer and offers to become somebody else first.
 * Signing out does not move the address, so the same question is asked of whoever signs in next.
 */
export function StandaloneLayout({ identity, children }: { identity?: Identity; children: ReactNode }) {
  const { t } = useI18n();
  const signOut = useSignOut();

  return (
    <main className="standalone">
      <div className="standalone-top">
        <Brand link={false} />
        <Popover
          label={t('common.profile.preferences')}
          align="end"
          trigger={(props) => <IconButton icon={SlidersHorizontal} label={t('common.profile.preferences')} {...props} />}
        >
          {() => <Preferences />}
        </Popover>
      </div>

      <div className="standalone-card">{children}</div>

      {identity && (
        <p className="standalone-foot t-meta">
          <span>
            {identity.actingFor
              ? t('standalone.signedInFor', { name: identity.displayName, owner: identity.actingFor.displayName })
              : t('standalone.signedInAs', { name: identity.displayName })}
          </span>
          <button type="button" className="link" disabled={signOut.isPending} onClick={() => void signOut.mutateAsync().catch(() => undefined)}>
            {t('standalone.switch')}
          </button>
        </p>
      )}
    </main>
  );
}

/** The card's heading. It takes the focus on arrival: a page that opens on a question has no field to land on. */
export function StandaloneTitle({ children }: { children: ReactNode }) {
  const ref = useRef<HTMLHeadingElement>(null);
  useEffect(() => ref.current?.focus(), []);
  return (
    <h1 ref={ref} tabIndex={-1} className="t-page outline-none">
      {children}
    </h1>
  );
}
