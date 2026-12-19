import { useCallback, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode, type Ref } from 'react';
import { createPortal } from 'react-dom';
import type { LucideIcon } from 'lucide-react';

import { useDismiss } from '../hooks/useDismiss';

import { ICON_SIZE, ICON_STROKE } from './Button';
import { cx } from './cx';

/** What the control that opens a popover must be given. Spread it on a Button or an IconButton. */
export type TriggerProps = {
  ref: Ref<HTMLButtonElement>;
  onClick: () => void;
  'aria-expanded': boolean;
  'aria-haspopup': 'menu' | 'dialog';
  'aria-controls': string | undefined;
};

export type PopoverProps = {
  /** Names the panel for assistive technology. */
  label: string;
  trigger: (props: TriggerProps) => ReactNode;
  /** Which edge of the trigger the panel lines up with. */
  align?: 'start' | 'end';
  /** The panel's content; `close` shuts it and hands focus back to the trigger. */
  children: (close: () => void) => ReactNode;
  role?: 'dialog' | 'menu';
  className?: string;
  onOpenChange?: (open: boolean) => void;
};

const GAP = 4;
const MARGIN = 8;

/**
 * A panel anchored to the control that opened it. Drawn in a portal at the end of <body> and placed
 * with fixed coordinates, so no card, table or scrolling container can clip it; it flips above the
 * trigger when there is no room below, and is kept inside the window.
 */
export function Popover({ label, trigger, align = 'start', children, role = 'dialog', className, onOpenChange }: PopoverProps) {
  const [open, setOpenState] = useState(false);
  const [position, setPosition] = useState<{ top: number; left: number } | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const id = useId();

  const setOpen = useCallback(
    (next: boolean) => {
      setOpenState(next);
      if (!next) setPosition(null);
      onOpenChange?.(next);
    },
    [onOpenChange],
  );

  const close = useCallback(() => {
    setOpen(false);
    triggerRef.current?.focus();
  }, [setOpen]);

  useDismiss(open, panelRef, triggerRef, () => setOpen(false));

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const anchor = triggerRef.current?.getBoundingClientRect();
      const panel = panelRef.current?.getBoundingClientRect();
      if (!anchor || !panel) return;
      const below = anchor.bottom + GAP;
      const top = below + panel.height > window.innerHeight - MARGIN && anchor.top - GAP - panel.height >= MARGIN
        ? anchor.top - GAP - panel.height
        : below;
      const wanted = align === 'end' ? anchor.right - panel.width : anchor.left;
      const left = Math.max(MARGIN, Math.min(wanted, window.innerWidth - panel.width - MARGIN));
      setPosition({ top: Math.max(MARGIN, top), left });
    };
    place();
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [open, align]);

  return (
    <>
      {trigger({
        ref: triggerRef,
        onClick: () => setOpen(!open),
        'aria-expanded': open,
        'aria-haspopup': role,
        'aria-controls': open ? id : undefined,
      })}
      {open &&
        createPortal(
          <div
            ref={panelRef}
            id={id}
            role={role}
            aria-label={label}
            className={cx('popover', className)}
            // Placed once measured; hidden for the one frame before that so it never jumps.
            style={position ? { top: position.top, left: position.left } : { top: 0, left: 0, visibility: 'hidden' }}
          >
            <PanelBody render={children} close={close} />
          </div>,
          document.body,
        )}
    </>
  );
}

/** The panel's content, as a component of its own: `close` is then a prop, not a value read while rendering. */
function PanelBody({ render, close }: { render: (close: () => void) => ReactNode; close: () => void }) {
  return <>{render(close)}</>;
}

export type MenuItem =
  | {
      id: string;
      label: string;
      /** 12px, muted, under the label. */
      description?: string;
      /** Drawn in a muted square. */
      icon?: LucideIcon;
      onSelect: () => void;
      /** A destructive entry: danger-coloured label. It still confirms in a ConfirmDialog. */
      danger?: boolean;
      disabled?: boolean;
    }
  | { separator: true; id: string };

export type MenuProps = {
  label: string;
  trigger: (props: TriggerProps) => ReactNode;
  items: MenuItem[];
  align?: 'start' | 'end';
};

/** A list of actions behind one button: a row's "More actions", a page's actions menu. */
export function Menu({ label, trigger, items, align = 'end' }: MenuProps) {
  return (
    <Popover label={label} trigger={trigger} align={align} role="menu">
      {(close) => <MenuList items={items} close={close} />}
    </Popover>
  );
}

function MenuList({ items, close }: { items: MenuItem[]; close: () => void }) {
  const ref = useRef<HTMLDivElement>(null);

  const buttons = () => Array.from(ref.current?.querySelectorAll<HTMLButtonElement>('button:not([disabled])') ?? []);

  // The first entry takes the focus, so the menu is usable from the keyboard the moment it opens.
  useLayoutEffect(() => {
    buttons()[0]?.focus({ preventScroll: true });
  }, []);

  function onKeyDown(event: KeyboardEvent) {
    const list = buttons();
    const index = list.indexOf(document.activeElement as HTMLButtonElement);
    const move = (to: number) => {
      event.preventDefault();
      list[(to + list.length) % list.length]?.focus();
    };
    if (event.key === 'ArrowDown') move(index + 1);
    else if (event.key === 'ArrowUp') move(index - 1);
    else if (event.key === 'Home') move(0);
    else if (event.key === 'End') move(list.length - 1);
    else if (event.key === 'Tab') close();
  }

  return (
    <div ref={ref} className="menu" onKeyDown={onKeyDown}>
      {items.map((item) =>
        'separator' in item ? (
          <div key={item.id} className="menu-sep" role="separator" />
        ) : (
          <button
            key={item.id}
            type="button"
            role="menuitem"
            className={cx('menu-item', item.danger && 'menu-item-danger')}
            disabled={item.disabled}
            onClick={() => {
              close();
              item.onSelect();
            }}
          >
            {item.icon && (
              <span className="menu-item-icon">
                <item.icon size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
              </span>
            )}
            <span className="menu-item-text">
              {item.label}
              {item.description && <span className="menu-item-desc">{item.description}</span>}
            </span>
          </button>
        ),
      )}
    </div>
  );
}
