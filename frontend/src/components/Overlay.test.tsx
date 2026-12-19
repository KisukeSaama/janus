import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';

import { renderWithProviders } from '../test/render';
import { ConfirmDialog, Drawer, Modal } from './Overlay';

function Host({ sealed = false, onClose = vi.fn() }: { sealed?: boolean; onClose?: () => void }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button onClick={() => setOpen(true)}>Open</button>
      <Modal
        open={open}
        sealed={sealed}
        title="Rename service"
        onClose={() => {
          onClose();
          setOpen(false);
        }}
        footer={<button>Save</button>}
      >
        <input aria-label="Name" />
      </Modal>
    </>
  );
}

describe('Modal', () => {
  it('is a modal dialog named by its title, with the focus on its first field', async () => {
    renderWithProviders(<Host />);
    await userEvent.setup().click(screen.getByRole('button', { name: 'Open' }));

    const dialog = screen.getByRole('dialog', { name: 'Rename service' });
    expect(dialog).toHaveAttribute('aria-modal', 'true');
    expect(screen.getByLabelText('Name')).toHaveFocus();
  });

  it('keeps Tab inside it, in both directions', async () => {
    const user = userEvent.setup();
    renderWithProviders(<Host />);
    await user.click(screen.getByRole('button', { name: 'Open' }));

    // Close button, the field, Save: the last hands back to the first.
    await user.tab();
    expect(screen.getByRole('button', { name: 'Save' })).toHaveFocus();
    await user.tab();
    expect(screen.getByRole('button', { name: 'Close' })).toHaveFocus();
    await user.tab({ shift: true });
    expect(screen.getByRole('button', { name: 'Save' })).toHaveFocus();
  });

  it('closes on Escape and gives the focus back to what opened it', async () => {
    const user = userEvent.setup();
    renderWithProviders(<Host />);
    await user.click(screen.getByRole('button', { name: 'Open' }));
    await user.keyboard('{Escape}');

    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Open' })).toHaveFocus();
  });

  it('closes on a press outside it and on its close button', async () => {
    const user = userEvent.setup();
    renderWithProviders(<Host />);

    await user.click(screen.getByRole('button', { name: 'Open' }));
    await user.click(screen.getByRole('button', { name: 'Close' }));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Open' }));
    await user.pointer({ keys: '[MouseLeft]', target: screen.getByRole('dialog').parentElement! });
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('cannot be closed while sealed: not by Escape, not from outside, not by its button', async () => {
    const onClose = vi.fn();
    const user = userEvent.setup();
    renderWithProviders(<Host sealed onClose={onClose} />);
    await user.click(screen.getByRole('button', { name: 'Open' }));

    await user.keyboard('{Escape}');
    await user.pointer({ keys: '[MouseLeft]', target: screen.getByRole('dialog').parentElement! });
    expect(screen.getByRole('button', { name: 'Close' })).toBeDisabled();
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole('dialog')).toBeInTheDocument();
  });
});

describe('Drawer', () => {
  it('is the same dialog, drawn from the edge', async () => {
    renderWithProviders(
      <Drawer open onClose={() => undefined} title="Call detail">
        detail
      </Drawer>,
    );
    expect(screen.getByRole('dialog', { name: 'Call detail' })).toHaveClass('drawer');
  });
});

describe('ConfirmDialog', () => {
  const props = { open: true, title: 'Delete billing-worker?', confirmLabel: 'Delete service', onConfirm: vi.fn(), onCancel: vi.fn() };

  it('opens with the focus on Cancel when the action is destructive, and confirms in solid danger', () => {
    renderWithProviders(
      <ConfirmDialog {...props} destructive>
        Its key stops working immediately.
      </ConfirmDialog>,
    );
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus();
    expect(screen.getByRole('button', { name: 'Delete service' })).toHaveClass('btn-danger');
    expect(screen.getByRole('dialog', { name: 'Delete billing-worker?' })).toHaveTextContent('Its key stops working immediately.');
  });

  it('opens with the focus on the confirmation when nothing is destroyed', () => {
    renderWithProviders(
      <ConfirmDialog {...props} confirmLabel="Rotate key">
        The service must fetch its new key.
      </ConfirmDialog>,
    );
    expect(screen.getByRole('button', { name: 'Rotate key' })).toHaveFocus();
    expect(screen.getByRole('button', { name: 'Rotate key' })).toHaveClass('btn-primary');
  });

  it('answers each button once', async () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();
    const user = userEvent.setup();
    renderWithProviders(
      <ConfirmDialog {...props} destructive onConfirm={onConfirm} onCancel={onCancel}>
        body
      </ConfirmDialog>,
    );
    await user.click(screen.getByRole('button', { name: 'Delete service' }));
    expect(onConfirm).toHaveBeenCalledOnce();
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onCancel).toHaveBeenCalledOnce();
  });

  it('is sealed while pending, and shows why it failed without closing', async () => {
    const onCancel = vi.fn();
    const user = userEvent.setup();
    const { rerender } = renderWithProviders(
      <ConfirmDialog {...props} destructive pending onCancel={onCancel}>
        body
      </ConfirmDialog>,
    );
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Delete service' })).toBeDisabled();
    await user.keyboard('{Escape}');
    expect(onCancel).not.toHaveBeenCalled();

    rerender(
      <ConfirmDialog {...props} destructive error="It still has 3 accesses." onCancel={onCancel}>
        body
      </ConfirmDialog>,
    );
    expect(screen.getByRole('alert')).toHaveTextContent('It still has 3 accesses.');
    expect(screen.getByRole('dialog')).toBeInTheDocument();
  });
});
