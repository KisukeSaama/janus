import type { ComponentPropsWithRef, ReactNode } from 'react';

import { Field, Input } from './Field';

/**
 * Every field a secret is typed into: a secret for an API, an OAuth client, a password.
 *
 * It takes no `value` and no `defaultValue`, so it cannot be made controlled by accident: React
 * reflects a controlled value into the element's `value` attribute, which would put what is typed in
 * the page's markup. Callers read it from the form on submit, or hold it with `useSecretInput`.
 *
 * Two kinds, because password managers are welcome at one and a hazard at the other:
 * - `upstream` (the default) is a value that belongs to another company's API. Autofill is refused,
 *   including through the attributes the managers that ignore `autocomplete` read instead.
 * - `password` is this console's own, at sign-in and on an account. The caller states
 *   `current-password` or `new-password`, which is what lets a manager fill and save it.
 */
export type SecretFieldProps = Omit<ComponentPropsWithRef<'input'>, 'type' | 'value' | 'defaultValue'> & {
  label: string;
  help?: ReactNode;
  error?: ReactNode;
  optional?: boolean;
  kind?: 'upstream' | 'password';
};

export function SecretField({ label, help, error, optional, kind = 'upstream', ...rest }: SecretFieldProps) {
  const ignored =
    kind === 'upstream' ? { autoComplete: 'off', 'data-1p-ignore': '', 'data-lpignore': 'true', 'data-bwignore': '' } : {};
  return (
    <Field label={label} help={help} error={error} optional={optional}>
      <Input
        code={kind === 'upstream'}
        autoCorrect="off"
        autoCapitalize="none"
        spellCheck={false}
        {...rest}
        // Last, so no caller can switch autofill back on for a value that is not this site's.
        {...ignored}
        type="password"
      />
    </Field>
  );
}
