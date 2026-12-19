import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';

import { renderWithProviders } from '../test/render';
import { FilterTag, SegmentedControl, Stepper, tabId, Tabs } from './Controls';

describe('SegmentedControl', () => {
  function Host({ onChange }: { onChange: (value: string) => void }) {
    const [value, setValue] = useState('24h');
    return (
      <SegmentedControl
        label="Period"
        value={value}
        onChange={(next) => {
          setValue(next);
          onChange(next);
        }}
        options={[
          { value: '24h', label: '24 h' },
          { value: '7d', label: '7 days' },
          { value: '30d', label: '30 days', disabled: true },
        ]}
      />
    );
  }

  it('is a radio group with one choice checked', async () => {
    const onChange = vi.fn();
    renderWithProviders(<Host onChange={onChange} />);
    expect(screen.getByRole('radiogroup', { name: 'Period' })).toBeInTheDocument();
    expect(screen.getByRole('radio', { name: '24 h' })).toBeChecked();

    await userEvent.setup().click(screen.getByRole('radio', { name: '7 days' }));
    expect(onChange).toHaveBeenCalledWith('7d');
    expect(screen.getByRole('radio', { name: '7 days' })).toBeChecked();
  });

  it('moves with the arrow keys, skipping a disabled choice, and keeps one tab stop', async () => {
    const onChange = vi.fn();
    const user = userEvent.setup();
    renderWithProviders(<Host onChange={onChange} />);

    await user.tab();
    expect(screen.getByRole('radio', { name: '24 h' })).toHaveFocus();
    await user.keyboard('{ArrowRight}');
    expect(screen.getByRole('radio', { name: '7 days' })).toHaveFocus();
    await user.keyboard('{ArrowRight}');
    expect(screen.getByRole('radio', { name: '24 h' })).toBeChecked();
    expect(screen.getByRole('radio', { name: '30 days' })).toBeDisabled();
  });
});

describe('FilterTag', () => {
  it('names what its button removes', async () => {
    const onRemove = vi.fn();
    renderWithProviders(<FilterTag label="API: Stripe" onRemove={onRemove} />);
    await userEvent.setup().click(screen.getByRole('button', { name: 'Remove filter API: Stripe' }));
    expect(onRemove).toHaveBeenCalledOnce();
  });
});

describe('Tabs', () => {
  it('selects by click and by arrow key, and names the panel’s tab', async () => {
    function Host() {
      const [value, setValue] = useState<'a' | 'b'>('a');
      return (
        <>
          <Tabs label="Settings" value={value} onChange={setValue} tabs={[{ id: 'a', label: 'Accounts' }, { id: 'b', label: 'Assistants' }]} />
          <div role="tabpanel" aria-labelledby={tabId(value)} />
        </>
      );
    }
    const user = userEvent.setup();
    renderWithProviders(<Host />);

    expect(screen.getByRole('tab', { name: 'Accounts' })).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByRole('tabpanel')).toHaveAccessibleName('Accounts');

    await user.click(screen.getByRole('tab', { name: 'Assistants' }));
    expect(screen.getByRole('tabpanel')).toHaveAccessibleName('Assistants');

    await user.keyboard('{ArrowRight}');
    expect(screen.getByRole('tab', { name: 'Accounts' })).toHaveFocus();
    expect(screen.getByRole('tab', { name: 'Accounts' })).toHaveAttribute('aria-selected', 'true');
  });
});

describe('Stepper', () => {
  it('marks the step being done, and the ones behind it', () => {
    renderWithProviders(<Stepper label="Setup" steps={['API', 'Service', 'Ready']} current={1} />);
    const steps = screen.getAllByRole('listitem');
    expect(steps[0]).toHaveAttribute('data-done');
    expect(steps[1]).toHaveAttribute('aria-current', 'step');
    expect(steps[2]).not.toHaveAttribute('aria-current');
  });
});
