import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';

import { renderWithProviders } from '../test/render';
import { Checkbox, Field, Input, SearchInput, Select, Textarea } from './Field';

describe('Field', () => {
  it('ties its label and its help to the control inside it', () => {
    renderWithProviders(
      <Field label="Base URL" help="HTTPS only.">
        <Input name="baseUrl" />
      </Field>,
    );
    const input = screen.getByLabelText('Base URL');
    expect(input).toHaveAccessibleDescription('HTTPS only.');
    expect(input).not.toHaveAttribute('aria-invalid');
  });

  it('replaces the help with the error, marks the control invalid and announces it', () => {
    renderWithProviders(
      <Field label="Path" help="Optional." error="Must start with a slash.">
        <Input />
      </Field>,
    );
    const input = screen.getByLabelText('Path');
    expect(input).toHaveAttribute('aria-invalid', 'true');
    expect(input).toHaveAccessibleDescription('Must start with a slash.');
    expect(screen.getByRole('alert')).toHaveTextContent('Must start with a slash.');
    expect(screen.queryByText('Optional.')).not.toBeInTheDocument();
  });

  it('says a field is optional beside its label', () => {
    renderWithProviders(
      <Field label="Quota" optional>
        <Input />
      </Field>,
    );
    expect(screen.getByText(/optional/)).toBeInTheDocument();
  });

  it('labels a select and a textarea the same way', async () => {
    const onChange = vi.fn();
    renderWithProviders(
      <>
        <Field label="Auth type">
          <Select
            placeholder="Choose"
            onChange={(e) => onChange(e.target.value)}
            options={[
              { value: 'BEARER', label: 'Bearer token' },
              { value: 'BASIC', label: 'Username and password' },
            ]}
          />
        </Field>
        <Field label="Origins">
          <Textarea />
        </Field>
      </>,
    );
    await userEvent.setup().selectOptions(screen.getByLabelText('Auth type'), 'Bearer token');
    expect(onChange).toHaveBeenCalledWith('BEARER');
    expect(screen.getByRole('option', { name: 'Choose' })).toHaveValue('');
    expect(screen.getByLabelText('Origins').tagName).toBe('TEXTAREA');
  });

  it('keeps a disabled control out of reach', async () => {
    renderWithProviders(
      <Field label="Name">
        <Input disabled />
      </Field>,
    );
    await userEvent.setup().type(screen.getByLabelText('Name'), 'x');
    expect(screen.getByLabelText('Name')).toHaveValue('');
  });
});

describe('Checkbox', () => {
  it('is named by its label, described by its help, and off unless told otherwise', async () => {
    renderWithProviders(<Checkbox label="Hand keys" help="Only for a fresh service." />);
    const box = screen.getByRole('checkbox', { name: 'Hand keys' });
    expect(box).not.toBeChecked();
    expect(box).toHaveAccessibleDescription('Only for a fresh service.');
    await userEvent.setup().click(screen.getByText('Hand keys'));
    expect(box).toBeChecked();
  });
});

describe('SearchInput', () => {
  it('reports what is typed and is named for assistive technology', async () => {
    function Host() {
      const [value, setValue] = useState('');
      return <SearchInput value={value} onChange={setValue} label="Search services" placeholder="Search services by name" />;
    }
    renderWithProviders(<Host />);
    const input = screen.getByRole('searchbox', { name: 'Search services' });
    await userEvent.setup().type(input, 'bill');
    expect(input).toHaveValue('bill');
    expect(input).toHaveAttribute('placeholder', 'Search services by name');
  });
});
