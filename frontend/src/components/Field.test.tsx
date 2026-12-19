import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';

import { renderWithProviders } from '../test/render';
import { Badge } from './Display';
import { Checkbox, Field, Input, RadioList, SearchInput, Select, Textarea } from './Field';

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

describe('Field readOnly', () => {
  it('names a value that is shown rather than typed, as a group and not a label without a control', () => {
    const { container } = renderWithProviders(
      <Field readOnly label="Gateway URL" help="Services call it here.">
        <code>https://janus.example.net/gateway/stripe</code>
      </Field>,
    );
    const group = screen.getByRole('group', { name: 'Gateway URL' });
    expect(group).toHaveTextContent('https://janus.example.net/gateway/stripe');
    expect(group).toHaveAccessibleDescription('Services call it here.');
    expect(container.querySelector('label')).toBeNull();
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

describe('SearchInput block', () => {
  it('fills its container when it is not in a toolbar', () => {
    const { container } = renderWithProviders(<SearchInput block value="" onChange={vi.fn()} label="Search the catalogue" placeholder="Search by name" />);
    expect(container.querySelector('.search')).toHaveClass('search-block');
  });
});

describe('RadioList', () => {
  const options = [
    { value: 'p1', title: 'Stripe', meta: '/gateway/stripe', badge: <Badge tone="success">Ready</Badge> },
    { value: 'p2', title: 'GitHub', meta: '/gateway/github', badge: <Badge tone="warning">Secret missing</Badge> },
  ];

  it('is one named group of radios, each named by its title, its address and its state', async () => {
    const onChange = vi.fn();
    renderWithProviders(<RadioList label="APIs" name="api" options={options} value="p1" onChange={onChange} />);
    const group = screen.getByRole('radiogroup', { name: 'APIs' });
    expect(group).toBeInTheDocument();
    expect(screen.getByRole('radio', { name: /Stripe.*Ready/ })).toBeChecked();
    await userEvent.setup().click(screen.getByRole('radio', { name: /GitHub.*Secret missing/ }));
    expect(onChange).toHaveBeenCalledWith('p2');
  });
});
