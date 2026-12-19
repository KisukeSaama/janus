import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { describe, expect, it } from 'vitest';

import { useSecretInput } from '../hooks/useSecretInput';
import { renderWithProviders } from '../test/render';
import { SecretField } from './SecretField';

/**
 * The one field secrets are typed into. React reflects a controlled input's value into its `value`
 * attribute, so the guarantee tested here is that what is typed is the element's property only and
 * never part of the markup — and, below, that no screen types a secret into anything else.
 */

const SENTINEL = 'SENTINEL_never_in_markup';

/** A screen that holds the value across the field unmounting, the way the setup flow's steps do. */
function Held() {
  const secret = useSecretInput();
  const [shown, setShown] = useState(true);
  const [sent, setSent] = useState('');
  return (
    <>
      {shown && <SecretField label="Key" {...secret.field} />}
      <button onClick={() => setShown((s) => !s)}>toggle</button>
      <button onClick={() => setSent(String(secret.read().length))}>send</button>
      <button onClick={secret.clear}>clear</button>
      <output>{secret.filled ? 'filled' : 'empty'}</output>
      <output>{sent}</output>
    </>
  );
}

describe('SecretField', () => {
  it('refuses autofill for a value that belongs to another API, whatever the caller asked', () => {
    renderWithProviders(<SecretField label="Key" autoComplete="new-password" />);

    const field = screen.getByLabelText('Key');
    expect(field).toHaveAttribute('type', 'password');
    expect(field).toHaveAttribute('autocomplete', 'off');
    expect(field).toHaveAttribute('data-1p-ignore');
    expect(field).toHaveAttribute('data-lpignore', 'true');
    expect(field).toHaveAttribute('data-bwignore');
    expect(field).toHaveAttribute('spellcheck', 'false');
  });

  it('leaves this site’s own passwords to the password manager', () => {
    renderWithProviders(<SecretField label="Password" kind="password" autoComplete="current-password" />);

    const field = screen.getByLabelText('Password');
    expect(field).toHaveAttribute('autocomplete', 'current-password');
    expect(field).not.toHaveAttribute('data-1p-ignore');
  });

  it('never writes what is typed into the markup, and keeps it across the field remounting', async () => {
    const user = userEvent.setup();
    const { container } = renderWithProviders(<Held />);

    await user.type(screen.getByLabelText('Key'), SENTINEL);
    expect(screen.getByText('filled')).toBeInTheDocument();
    expect(container.innerHTML).not.toContain(SENTINEL);

    await user.click(screen.getByRole('button', { name: 'toggle' }));
    await user.click(screen.getByRole('button', { name: 'toggle' }));
    expect(screen.getByLabelText('Key')).toHaveValue(SENTINEL);
    expect(container.innerHTML).not.toContain(SENTINEL);

    await user.click(screen.getByRole('button', { name: 'send' }));
    expect(screen.getByText(String(SENTINEL.length))).toBeInTheDocument();
  });

  it('forgets the value once cleared, in the field and out of it', async () => {
    const user = userEvent.setup();
    renderWithProviders(<Held />);

    await user.type(screen.getByLabelText('Key'), SENTINEL);
    await user.click(screen.getByRole('button', { name: 'clear' }));
    expect(screen.getByLabelText('Key')).toHaveValue('');
    expect(screen.getByText('empty')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'toggle' }));
    await user.click(screen.getByRole('button', { name: 'toggle' }));
    expect(screen.getByLabelText('Key')).toHaveValue('');
  });
});

/**
 * The guard behind every per-screen test: a password-type input written anywhere but here is a field
 * that can be made controlled again without anybody noticing, so none may exist.
 */
describe('the console’s secret inputs', () => {
  const sources = import.meta.glob<string>(['../**/*.tsx', '!../**/*.test.tsx'], {
    query: '?raw',
    import: 'default',
    eager: true,
  });

  it('are all SecretFields', () => {
    expect(Object.keys(sources).length).toBeGreaterThan(20);
    const offenders = Object.entries(sources)
      .filter(([path]) => path !== './SecretField.tsx')
      .filter(([, source]) => /type=["{']*password/.test(source))
      .map(([path]) => path);
    expect(offenders).toEqual([]);
  });
});
