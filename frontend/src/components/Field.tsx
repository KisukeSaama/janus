import { createContext, useContext, useId, type ComponentPropsWithRef, type ReactNode } from 'react';
import { ChevronDown, Search } from 'lucide-react';

import { useI18n } from '../i18n';

import { ICON_SIZE, ICON_STROKE } from './Button';
import { cx } from './cx';

/**
 * What a control inside a `Field` needs to be tied to its label, its help and its error. Outside a
 * Field a control still works; it then needs an `aria-label` of its own.
 */
type FieldContext = { id: string; describedBy?: string; invalid: boolean };
const Context = createContext<FieldContext | null>(null);

function useField(props: { id?: string; 'aria-describedby'?: string; 'aria-invalid'?: unknown }) {
  const field = useContext(Context);
  return {
    id: props.id ?? field?.id,
    'aria-describedby': props['aria-describedby'] ?? field?.describedBy,
    'aria-invalid': (props['aria-invalid'] as boolean | undefined) ?? (field?.invalid ? true : undefined),
  };
}

export type FieldProps = {
  /** 12px, above the control. */
  label: string;
  /** One line, only when the field is not obvious. */
  help?: ReactNode;
  /** Replaces the help, in the danger colour, and marks the control invalid. */
  error?: ReactNode;
  /** Appends "optional" to the label. */
  optional?: boolean;
  className?: string;
  /** One control: Input, Select, Textarea. */
  children: ReactNode;
};

export function Field({ label, help, error, optional, className, children }: FieldProps) {
  const { t } = useI18n();
  const id = useId();
  const noteId = useId();
  const note = error || help;
  return (
    <div className={cx('field', className)}>
      <label htmlFor={id} className="field-label">
        {label}
        {optional && <span className="field-optional"> · {t('common.state.optional')}</span>}
      </label>
      <Context.Provider value={{ id, describedBy: note ? noteId : undefined, invalid: Boolean(error) }}>{children}</Context.Provider>
      {note && (
        <p id={noteId} className={error ? 'field-error' : 'field-help'} role={error ? 'alert' : undefined}>
          {note}
        </p>
      )}
    </div>
  );
}

export type InputProps = ComponentPropsWithRef<'input'> & {
  /** Monospace, for a value matched literally: a URL, a path, a header name. */
  code?: boolean;
};

export function Input({ code, className, ...rest }: InputProps) {
  return <input type="text" {...rest} {...useField(rest)} className={cx('input', code && 'input-code', className)} />;
}

export type TextareaProps = ComponentPropsWithRef<'textarea'> & { code?: boolean };

export function Textarea({ code, className, ...rest }: TextareaProps) {
  return <textarea rows={3} {...rest} {...useField(rest)} className={cx('input', code && 'input-code', className)} />;
}

export type SelectOption = { value: string; label: string; disabled?: boolean };

export type SelectProps = Omit<ComponentPropsWithRef<'select'>, 'children'> & {
  options: SelectOption[];
  /** A first, empty option: "All services", "Choose an API". */
  placeholder?: string;
  /** A filter: no border until touched, reads as a label with a chevron. */
  quiet?: boolean;
};

export function Select({ options, placeholder, quiet, className, ...rest }: SelectProps) {
  return (
    <span className={cx('select-wrap', quiet && 'select-quiet')}>
      <select {...rest} {...useField(rest)} className={cx('input', className)}>
        {placeholder !== undefined && <option value="">{placeholder}</option>}
        {options.map((option) => (
          <option key={option.value} value={option.value} disabled={option.disabled}>
            {option.label}
          </option>
        ))}
      </select>
      <ChevronDown size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
    </span>
  );
}

export type CheckboxProps = Omit<ComponentPropsWithRef<'input'>, 'type'> & {
  label: string;
  help?: ReactNode;
};

export function Checkbox({ label, help, className, ...rest }: CheckboxProps) {
  const id = useId();
  const helpId = useId();
  return (
    <div className={cx('check', className)}>
      <input id={id} type="checkbox" aria-describedby={help ? helpId : undefined} {...rest} />
      <div>
        <label htmlFor={id} className="check-label">
          {label}
        </label>
        {help && (
          <p id={helpId} className="field-help">
            {help}
          </p>
        )}
      </div>
    </div>
  );
}

export type SearchInputProps = {
  value: string;
  onChange: (value: string) => void;
  /** Its accessible name: there is no visible label. */
  label: string;
  /** Specific: "Search services by name", never "Search…". */
  placeholder: string;
  className?: string;
};

export function SearchInput({ value, onChange, label, placeholder, className }: SearchInputProps) {
  return (
    <div className={cx('search', className)}>
      <Search size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
      <input
        className="input"
        type="search"
        value={value}
        onChange={(event) => onChange(event.target.value)}
        placeholder={placeholder}
        aria-label={label}
      />
    </div>
  );
}
