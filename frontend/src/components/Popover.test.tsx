import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Pencil, Trash2 } from 'lucide-react';
import { describe, expect, it, vi } from 'vitest';

import { renderWithProviders } from '../test/render';
import { Menu, Popover } from './Popover';

describe('Popover', () => {
  const ui = (
    <div style={{ overflow: 'hidden' }} data-testid="clip">
      <Popover label="Preferences" trigger={(props) => <button {...props}>Open</button>}>
        {(close) => <button onClick={close}>Done</button>}
      </Popover>
    </div>
  );

  it('opens from its trigger, outside whatever container the trigger sits in', async () => {
    renderWithProviders(ui);
    const trigger = screen.getByRole('button', { name: 'Open' });
    expect(trigger).toHaveAttribute('aria-expanded', 'false');

    await userEvent.setup().click(trigger);
    const panel = screen.getByRole('dialog', { name: 'Preferences' });
    expect(trigger).toHaveAttribute('aria-expanded', 'true');
    expect(trigger).toHaveAttribute('aria-controls', panel.id);
    // In a portal on <body>: an overflow-hidden card or table cannot clip it.
    expect(screen.getByTestId('clip')).not.toContainElement(panel);
    expect(panel.parentElement).toBe(document.body);
  });

  it('closes on Escape, on a press outside, on its trigger and from inside, and hands focus back', async () => {
    const user = userEvent.setup();
    renderWithProviders(ui);
    const trigger = screen.getByRole('button', { name: 'Open' });

    await user.click(trigger);
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();

    await user.click(trigger);
    await user.click(document.body);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    await user.click(trigger);
    await user.click(trigger);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    await user.click(trigger);
    await user.click(screen.getByRole('button', { name: 'Done' }));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });
});

describe('Menu', () => {
  const setup = () => {
    const rename = vi.fn();
    const remove = vi.fn();
    renderWithProviders(
      <Menu
        label="Actions for billing-worker"
        trigger={(props) => <button {...props}>More</button>}
        items={[
          { id: 'rename', label: 'Rename', icon: Pencil, onSelect: rename },
          { id: 'pause', label: 'Pause', description: 'Calls are refused until resumed', onSelect: vi.fn(), disabled: true },
          { separator: true, id: 'sep' },
          { id: 'delete', label: 'Delete', icon: Trash2, danger: true, onSelect: remove },
        ]}
      />,
    );
    return { rename, remove, user: userEvent.setup() };
  };

  it('is a menu whose first entry takes the focus, walked with the arrow keys', async () => {
    const { user } = setup();
    await user.click(screen.getByRole('button', { name: 'More' }));

    expect(screen.getByRole('menu', { name: 'Actions for billing-worker' })).toBeInTheDocument();
    expect(screen.getByRole('menuitem', { name: 'Rename' })).toHaveFocus();
    // The disabled entry is skipped.
    await user.keyboard('{ArrowDown}');
    expect(screen.getByRole('menuitem', { name: 'Delete' })).toHaveFocus();
    await user.keyboard('{ArrowDown}');
    expect(screen.getByRole('menuitem', { name: 'Rename' })).toHaveFocus();
    expect(screen.getByRole('menuitem', { name: /Pause/ })).toBeDisabled();
    expect(screen.getByText('Calls are refused until resumed')).toBeInTheDocument();
  });

  it('runs the entry chosen, then closes', async () => {
    const { user, rename, remove } = setup();
    await user.click(screen.getByRole('button', { name: 'More' }));
    await user.keyboard('{Enter}');
    expect(rename).toHaveBeenCalledOnce();
    expect(screen.queryByRole('menu')).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'More' }));
    await user.click(screen.getByRole('menuitem', { name: 'Delete' }));
    expect(remove).toHaveBeenCalledOnce();
    expect(screen.getByRole('button', { name: 'More' })).toHaveFocus();
  });
});
