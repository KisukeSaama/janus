import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { CircleAlert, CircleCheck } from 'lucide-react';

import { ICON_SIZE, ICON_STROKE } from './Button';

type ToastTone = 'success' | 'danger';
type Toast = { id: number; message: string; tone: ToastTone };

/** How long a toast stays: DESIGN.md, "Success: toast bottom right, 4s". */
export const TOAST_MS = 4000;

type ToastApi = {
  /** Says that something worked. Bottom right, four seconds. */
  success: (message: string) => void;
  /** For a failure with no place of its own on the screen. Prefer an inline Note or ErrorState. */
  error: (message: string) => void;
};

const Context = createContext<ToastApi | null>(null);

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const next = useRef(0);
  const timers = useRef(new Set<number>());

  useEffect(() => {
    const pending = timers.current;
    return () => pending.forEach((timer) => window.clearTimeout(timer));
  }, []);

  const push = useCallback((message: string, tone: ToastTone) => {
    const id = next.current++;
    setToasts((current) => [...current, { id, message, tone }]);
    const timer = window.setTimeout(() => {
      timers.current.delete(timer);
      setToasts((current) => current.filter((toast) => toast.id !== id));
    }, TOAST_MS);
    timers.current.add(timer);
  }, []);

  const api = useMemo<ToastApi>(
    () => ({ success: (message) => push(message, 'success'), error: (message) => push(message, 'danger') }),
    [push],
  );

  return (
    <Context.Provider value={api}>
      {children}
      {/* Always in the document, so a screen reader is already listening when the first one arrives. */}
      <div className="toasts" role="status" aria-live="polite">
        {toasts.map((toast) => {
          const Icon = toast.tone === 'success' ? CircleCheck : CircleAlert;
          return (
            <div key={toast.id} className="toast">
              <Icon size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
              <span>{toast.message}</span>
            </div>
          );
        })}
      </div>
    </Context.Provider>
  );
}

const NOOP: ToastApi = { success: () => undefined, error: () => undefined };

/** Outside a provider (a component rendered alone in a test) a toast is simply not shown. */
// eslint-disable-next-line react-refresh/only-export-components
export function useToast(): ToastApi {
  return useContext(Context) ?? NOOP;
}
