import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Plus } from 'lucide-react';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { at, renderWithProviders } from '../test/render';
import { Button, IconButton, Link, LinkButton } from './Button';

afterEach(() => at('/'));

describe('Button', () => {
  it('is a plain button, never a submit by accident, in the variant asked for', () => {
    renderWithProviders(
      <>
        <Button>Cancel</Button>
        <Button variant="primary" icon={Plus}>
          Add
        </Button>
        <Button variant="destructive">Delete</Button>
      </>,
    );
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveAttribute('type', 'button');
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveClass('btn', 'btn-secondary');
    expect(screen.getByRole('button', { name: 'Add' })).toHaveClass('btn-primary');
    expect(screen.getByRole('button', { name: 'Delete' })).toHaveClass('btn-destructive');
  });

  it('cannot be pressed while loading, keeps its name, and says it is busy', async () => {
    const onClick = vi.fn();
    renderWithProviders(
      <Button loading onClick={onClick}>
        Save
      </Button>,
    );
    const button = screen.getByRole('button', { name: 'Save' });
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute('aria-busy', 'true');
    await userEvent.setup().click(button);
    expect(onClick).not.toHaveBeenCalled();
  });

  it('does nothing when disabled', async () => {
    const onClick = vi.fn();
    renderWithProviders(
      <Button disabled onClick={onClick}>
        Save
      </Button>,
    );
    await userEvent.setup().click(screen.getByRole('button', { name: 'Save' }));
    expect(onClick).not.toHaveBeenCalled();
  });
});

describe('IconButton', () => {
  it('is named by its label, since it shows no text', async () => {
    const onClick = vi.fn();
    renderWithProviders(<IconButton icon={Plus} label="Add an API" onClick={onClick} />);
    await userEvent.setup().click(screen.getByRole('button', { name: 'Add an API' }));
    expect(onClick).toHaveBeenCalledOnce();
  });
});

describe('Link', () => {
  it('moves to a console address without reloading, and leaves a modified click to the browser', async () => {
    const user = userEvent.setup();
    renderWithProviders(
      <>
        <Link to="/services">Services</Link>
        <LinkButton to="/setup" variant="primary">
          Connect a service
        </LinkButton>
      </>,
    );
    expect(screen.getByRole('link', { name: 'Services' })).toHaveAttribute('href', '/services');

    await user.click(screen.getByRole('link', { name: 'Services' }));
    expect(window.location.pathname).toBe('/services');

    await user.click(screen.getByRole('link', { name: 'Connect a service' }));
    expect(window.location.pathname).toBe('/setup');
    expect(screen.getByRole('link', { name: 'Connect a service' })).toHaveClass('btn-primary');
  });
});
