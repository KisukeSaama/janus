import { useRef, type KeyboardEvent } from 'react';
import { X } from 'lucide-react';

import { useI18n } from '../i18n';

import { cx } from './cx';

function focusWhere(root: HTMLElement | null, match: (button: HTMLButtonElement) => boolean) {
  Array.from(root?.querySelectorAll('button') ?? [])
    .find(match)
    ?.focus();
}

export type SegmentedOption<T extends string> = { value: T; label: string; disabled?: boolean };

export type SegmentedControlProps<T extends string> = {
  /** Its accessible name. */
  label: string;
  options: SegmentedOption<T>[];
  value: T;
  onChange: (value: T) => void;
  className?: string;
};

/** A few exclusive choices on one line: a period, an outcome. Arrow keys move the choice. */
export function SegmentedControl<T extends string>({ label, options, value, onChange, className }: SegmentedControlProps<T>) {
  const ref = useRef<HTMLDivElement>(null);

  function onKeyDown(event: KeyboardEvent) {
    const step = event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : event.key === 'ArrowLeft' || event.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    const enabled = options.filter((option) => !option.disabled);
    const index = enabled.findIndex((option) => option.value === value);
    const next = enabled[(index + step + enabled.length) % enabled.length];
    onChange(next.value);
    focusWhere(ref.current, (button) => button.dataset.value === next.value);
  }

  return (
    <div ref={ref} role="radiogroup" aria-label={label} className={cx('segmented', className)} onKeyDown={onKeyDown}>
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          role="radio"
          data-value={option.value}
          aria-checked={option.value === value}
          tabIndex={option.value === value ? 0 : -1}
          disabled={option.disabled}
          onClick={() => onChange(option.value)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}

/** An active filter, said in words, with the button that removes it. */
export function FilterTag({ label, onRemove }: { label: string; onRemove: () => void }) {
  const { t } = useI18n();
  return (
    <span className="tag">
      {label}
      <button type="button" aria-label={t('common.action.removeFilter', { name: label })} onClick={onRemove}>
        <X size={12} strokeWidth={1.5} aria-hidden="true" />
      </button>
    </span>
  );
}

export type TabItem<T extends string> = { id: T; label: string };

export type TabsProps<T extends string> = {
  label: string;
  tabs: TabItem<T>[];
  value: T;
  onChange: (id: T) => void;
};

/**
 * The tab strip. The panel is the caller's: give it `role="tabpanel"` and
 * `aria-labelledby={tabId(value)}`. Arrow keys move between tabs.
 */
export function Tabs<T extends string>({ label, tabs, value, onChange }: TabsProps<T>) {
  const ref = useRef<HTMLDivElement>(null);

  function onKeyDown(event: KeyboardEvent) {
    const step = event.key === 'ArrowRight' ? 1 : event.key === 'ArrowLeft' ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    const index = tabs.findIndex((tab) => tab.id === value);
    const next = tabs[(index + step + tabs.length) % tabs.length];
    onChange(next.id);
    focusWhere(ref.current, (button) => button.id === tabId(next.id));
  }

  return (
    <div ref={ref} role="tablist" aria-label={label} className="tabs" onKeyDown={onKeyDown}>
      {tabs.map((tab) => (
        <button
          key={tab.id}
          id={tabId(tab.id)}
          type="button"
          role="tab"
          className="tab"
          aria-selected={tab.id === value}
          tabIndex={tab.id === value ? 0 : -1}
          onClick={() => onChange(tab.id)}
        >
          {tab.label}
        </button>
      ))}
    </div>
  );
}

// eslint-disable-next-line react-refresh/only-export-components
export const tabId = (id: string) => `tab-${id}`;

export type StepperProps = {
  label: string;
  steps: string[];
  /** Zero-based index of the step being done. */
  current: number;
};

/** Where the reader is in a short flow. Plain: a number, a label, a line. */
export function Stepper({ label, steps, current }: StepperProps) {
  return (
    <ol className="stepper" aria-label={label}>
      {steps.map((step, index) => (
        <li key={step} className="step" aria-current={index === current ? 'step' : undefined} data-done={index < current ? '' : undefined}>
          {index > 0 && <span className="step-line" aria-hidden="true" />}
          <span className="step-mark" aria-hidden="true">
            {index + 1}
          </span>
          {step}
        </li>
      ))}
    </ol>
  );
}
