import { useCallback, useRef, useState, type ChangeEvent } from 'react';

/**
 * A secret typed into a field that React does not control.
 *
 * A controlled input — `value={state}` — has React write the value into the element's `value`
 * attribute as well as its property, so whatever is typed ends up in the page's markup, where
 * anything that serialises the document finds it: an extension, a crash reporter, a saved copy, an
 * `innerHTML` taken for a bug report. Uncontrolled, the value is the element's property only.
 *
 * Screens still need to know whether something was typed, to enable a button or gate a step, and
 * a few need the value to outlive the field — a step back and forth in the setup flow, a box unticked
 * and ticked again — because a controlled field kept it and nobody should have to type a key twice.
 * So the value is held here, out of render state, and handed back to the field as a property when it
 * mounts again; what the screen renders from is only whether it is empty. `clear` empties both once
 * Janus has accepted it.
 */
export function useSecretInput() {
  const value = useRef('');
  const element = useRef<HTMLInputElement | null>(null);
  const [filled, setFilled] = useState(false);

  const ref = useCallback((el: HTMLInputElement | null) => {
    element.current = el;
    if (el && value.current) el.value = value.current;
  }, []);

  const onChange = useCallback((e: ChangeEvent<HTMLInputElement>) => {
    value.current = e.currentTarget.value;
    setFilled(value.current !== '');
  }, []);

  /** The value, for the request that carries it. Read in a handler, never while rendering. */
  const read = useCallback(() => value.current, []);

  const clear = useCallback(() => {
    value.current = '';
    if (element.current) element.current.value = '';
    setFilled(false);
  }, []);

  return { filled, read, clear, field: { ref, onChange } };
}

export type SecretInput = ReturnType<typeof useSecretInput>;
