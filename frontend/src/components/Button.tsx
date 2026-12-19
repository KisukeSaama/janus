import type { ComponentPropsWithRef, MouseEvent, ReactNode } from 'react';
import { Loader2, type LucideIcon } from 'lucide-react';

import { navigate } from '../app/routes';

import { cx } from './cx';

/**
 * `destructive` is danger-coloured text, for a destructive action offered on a page. `danger` is the
 * solid one, and belongs to the confirm button of a destructive modal only (ConfirmDialog uses it).
 */
export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'destructive' | 'danger';

export const ICON_SIZE = 16;
export const ICON_STROKE = 1.5;

type Common = {
  variant?: ButtonVariant;
  /** A 16px Lucide icon, left of the label. */
  icon?: LucideIcon;
  /** Disables the button and shows a spinner in place of the icon. The label does not change. */
  loading?: boolean;
  /** Full width of its container. */
  block?: boolean;
  children: ReactNode;
};

export type ButtonProps = Common & Omit<ComponentPropsWithRef<'button'>, 'children'>;

export function Button({ variant = 'secondary', icon: Icon, loading = false, block, className, disabled, children, ...rest }: ButtonProps) {
  return (
    <button
      type="button"
      {...rest}
      className={cx('btn', `btn-${variant}`, block && 'btn-block', className)}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
    >
      {loading ? (
        <Loader2 className="btn-spinner" size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
      ) : (
        Icon && <Icon size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
      )}
      {children}
    </button>
  );
}

export type IconButtonProps = Omit<ComponentPropsWithRef<'button'>, 'children' | 'aria-label'> & {
  icon: LucideIcon;
  /** What it does: its accessible name and its tooltip. */
  label: string;
  variant?: Exclude<ButtonVariant, 'primary' | 'danger'>;
  loading?: boolean;
};

export function IconButton({ icon: Icon, label, variant = 'ghost', loading = false, className, disabled, ...rest }: IconButtonProps) {
  return (
    <button
      type="button"
      title={label}
      {...rest}
      aria-label={label}
      className={cx('btn btn-icon', `btn-${variant}`, className)}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
    >
      {loading ? (
        <Loader2 className="btn-spinner" size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
      ) : (
        <Icon size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
      )}
    </button>
  );
}

/** A plain click on a console address moves without reloading; anything else is the browser's. */
function follow(event: MouseEvent<HTMLAnchorElement>, to: string, replace?: boolean) {
  if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
  event.preventDefault();
  navigate(to, { replace });
}

export type LinkProps = Omit<ComponentPropsWithRef<'a'>, 'href'> & {
  /** An address of the console, from `paths`. */
  to: string;
  replace?: boolean;
};

/** A link to a console address. Unstyled unless given a class; `className="link"` is the text link. */
export function Link({ to, replace, onClick, children, ...rest }: LinkProps) {
  return (
    <a
      {...rest}
      href={to}
      onClick={(event) => {
        onClick?.(event);
        follow(event, to, replace);
      }}
    >
      {children}
    </a>
  );
}

/** A link that looks like a button: the primary action of a screen when that action is a place. */
export function LinkButton({ to, variant = 'secondary', icon: Icon, block, className, children, ...rest }: Omit<Common, 'loading'> & LinkProps) {
  return (
    <Link {...rest} to={to} className={cx('btn', `btn-${variant}`, block && 'btn-block', className)}>
      {Icon && <Icon size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />}
      {children}
    </Link>
  );
}
