import type { ReactNode } from 'react';

/** A read-only value under a field-sized label: a `Field` for something that is not a control. */
export function Labelled({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="field">
      <span className="field-label">{label}</span>
      {children}
    </div>
  );
}
