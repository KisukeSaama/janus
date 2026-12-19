import { useEffect, useId, useRef, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { X } from 'lucide-react';

import { useFocusTrap } from '../hooks/useFocusTrap';
import { useI18n } from '../i18n';

import { Button, IconButton } from './Button';
import { Note } from './Display';
import { cx } from './cx';

type SurfaceProps = {
  open: boolean;
  /** Escape, the scrim and the close button all call it. Ignored while `sealed`. */
  onClose: () => void;
  title: string;
  /** While a request is on its way the surface cannot be closed: its outcome has to be read. */
  sealed?: boolean;
  /** Buttons, right-aligned, primary last. */
  footer?: ReactNode;
  children: ReactNode;
  /** Which element takes the focus on opening. Default: the first field, else the close button. */
  initialFocus?: 'first' | 'none';
};

function Surface({ open, onClose, title, sealed, footer, children, initialFocus = 'first', kind, wide }: SurfaceProps & { kind: 'modal' | 'drawer'; wide?: boolean }) {
  if (!open) return null;
  return (
    <Mounted onClose={onClose} title={title} sealed={sealed} footer={footer} initialFocus={initialFocus} kind={kind} wide={wide}>
      {children}
    </Mounted>
  );
}

function Mounted({ onClose, title, sealed, footer, children, initialFocus, kind, wide }: Omit<SurfaceProps, 'open'> & { kind: 'modal' | 'drawer'; wide?: boolean }) {
  const { t } = useI18n();
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const sealedRef = useRef(sealed);
  const closeRef = useRef(onClose);
  useEffect(() => {
    sealedRef.current = sealed;
    closeRef.current = onClose;
  });

  useFocusTrap(ref);

  // Focus moves in on opening and back to whatever opened it on closing.
  useEffect(() => {
    const opener = document.activeElement as HTMLElement | null;
    const node = ref.current;
    if (node && initialFocus !== 'none' && !node.contains(document.activeElement)) {
      const target =
        node.querySelector<HTMLElement>('[data-autofocus]') ??
        node.querySelector<HTMLElement>('.modal-body input:not([disabled]), .modal-body select:not([disabled]), .modal-body textarea:not([disabled])') ??
        node.querySelector<HTMLElement>('button:not([disabled])');
      target?.focus();
    }
    return () => opener?.focus?.();
  }, [initialFocus]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || sealedRef.current) return;
      event.stopPropagation();
      closeRef.current();
    };
    document.addEventListener('keydown', onKey);
    const overflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      document.removeEventListener('keydown', onKey);
      document.body.style.overflow = overflow;
    };
  }, []);

  return createPortal(
    <div
      className={cx('scrim', kind === 'drawer' && 'scrim-drawer')}
      onPointerDown={(event) => {
        if (event.target === event.currentTarget && !sealed) onClose();
      }}
    >
      <div ref={ref} role="dialog" aria-modal="true" aria-labelledby={titleId} className={cx(kind, wide && 'modal-wide')}>
        <div className="modal-head">
          <h2 id={titleId} className="t-section">
            {title}
          </h2>
          <IconButton icon={X} label={t('common.action.close')} onClick={onClose} disabled={sealed} />
        </div>
        <div className="modal-body">{children}</div>
        {footer && <div className="modal-foot">{footer}</div>}
      </div>
    </div>,
    document.body,
  );
}

export type ModalProps = SurfaceProps & { wide?: boolean };

/** A centred dialog for one short task. Traps focus, closes on Escape, restores focus on closing. */
export function Modal(props: ModalProps) {
  return <Surface {...props} kind="modal" />;
}

export type DrawerProps = SurfaceProps;

/** A panel from the right edge: the detail of a row, a form too long for a modal. */
export function Drawer(props: DrawerProps) {
  return <Surface {...props} kind="drawer" />;
}

export type ConfirmDialogProps = {
  open: boolean;
  title: string;
  /** What happens, in one or two sentences: the consequence, not "Are you sure?". */
  children: ReactNode;
  /** The verb: "Delete service", "Rotate key". */
  confirmLabel: string;
  /** A destructive confirmation: solid danger button, and the focus opens on Cancel. */
  destructive?: boolean;
  /** The request is on its way: both buttons wait, and the dialog cannot be closed. */
  pending?: boolean;
  /** Why it failed, shown in the dialog, which then stays open. */
  error?: string;
  onConfirm: () => void;
  onCancel: () => void;
};

/** The one modal every destructive action confirms in. */
export function ConfirmDialog({ open, title, children, confirmLabel, destructive, pending, error, onConfirm, onCancel }: ConfirmDialogProps) {
  const { t } = useI18n();
  return (
    <Modal
      open={open}
      onClose={onCancel}
      title={title}
      sealed={pending}
      footer={
        <>
          <Button onClick={onCancel} disabled={pending} data-autofocus={destructive ? '' : undefined}>
            {t('common.action.cancel')}
          </Button>
          <Button variant={destructive ? 'danger' : 'primary'} onClick={onConfirm} loading={pending} data-autofocus={destructive ? undefined : ''}>
            {confirmLabel}
          </Button>
        </>
      }
    >
      <div className="t-muted">{children}</div>
      {error && <Note tone="danger">{error}</Note>}
    </Modal>
  );
}
