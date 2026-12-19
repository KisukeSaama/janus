import { act, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { at, renderWithProviders } from '../test/render';
import { CodeBlock, CopyField, PageHeader, PageHeaderSlotProvider, Pagination } from './Page';
import { TOAST_MS, useToast } from './Toast';

afterEach(() => at('/'));

describe('PageHeader', () => {
  it('is the page’s one h1, names the document, and holds one action and the shell’s slot', () => {
    renderWithProviders(
      <PageHeaderSlotProvider slot={<button>Notifications</button>}>
        <PageHeader title="Services" action={<button>New service</button>} />
      </PageHeaderSlotProvider>,
    );
    expect(screen.getByRole('heading', { level: 1, name: 'Services' })).toBeInTheDocument();
    expect(document.title).toBe('Services · Janus');
    const buttons = screen.getAllByRole('button').map((b) => b.textContent);
    expect(buttons).toEqual(['New service', 'Notifications']);
  });

  it('offers the way back from a detail page, and a place for its state', async () => {
    renderWithProviders(<PageHeader title="billing-worker" back={{ label: 'Services', to: '/services' }} badge={<span>Active</span>} />);
    expect(screen.getByText('Active')).toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole('link', { name: 'Services' }));
    expect(window.location.pathname).toBe('/services');
  });
});

describe('Pagination', () => {
  it('draws nothing for a single page', () => {
    renderWithProviders(<Pagination page={0} totalPages={1} onChange={() => undefined} />);
    expect(screen.queryByRole('navigation')).not.toBeInTheDocument();
  });

  it('says where the reader is and moves one page at a time, stopping at both ends', async () => {
    const onChange = vi.fn();
    const user = userEvent.setup();
    const { rerender } = renderWithProviders(<Pagination page={0} totalPages={3} total={52} onChange={onChange} />);

    expect(screen.getByRole('navigation', { name: 'Pages' })).toHaveTextContent('52 rows · Page 1 of 3');
    expect(screen.getByRole('button', { name: 'Previous page' })).toBeDisabled();
    await user.click(screen.getByRole('button', { name: 'Next page' }));
    expect(onChange).toHaveBeenCalledWith(1);

    rerender(<Pagination page={2} totalPages={3} onChange={onChange} />);
    expect(screen.getByRole('button', { name: 'Next page' })).toBeDisabled();
    await user.click(screen.getByRole('button', { name: 'Previous page' }));
    expect(onChange).toHaveBeenLastCalledWith(1);
  });
});

describe('CopyField and CodeBlock', () => {
  it('copy the value they show, and say so', async () => {
    const user = userEvent.setup();
    const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue();
    renderWithProviders(
      <>
        <CopyField value="https://janus.example.net/gateway/stripe" copyLabel="Copy the gateway URL" />
        <CodeBlock code={'curl https://janus.example.net\n  -H "X: y"'} />
      </>,
    );

    await user.click(screen.getByRole('button', { name: 'Copy the gateway URL' }));
    expect(writeText).toHaveBeenCalledWith('https://janus.example.net/gateway/stripe');
    expect(await screen.findByText('Copied')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Copy' }));
    expect(writeText).toHaveBeenLastCalledWith('curl https://janus.example.net\n  -H "X: y"');
  });
});

describe('Toast', () => {
  function Host() {
    const toast = useToast();
    return <button onClick={() => toast.success('Service renamed')}>Go</button>;
  }

  it('says that something worked in a live region, then leaves after four seconds', () => {
    vi.useFakeTimers();
    renderWithProviders(<Host />);
    const region = screen.getByRole('status');
    expect(region).toHaveAttribute('aria-live', 'polite');

    act(() => screen.getByRole('button', { name: 'Go' }).click());
    expect(region).toHaveTextContent('Service renamed');

    act(() => void vi.advanceTimersByTime(TOAST_MS - 1));
    expect(region).toHaveTextContent('Service renamed');
    act(() => void vi.advanceTimersByTime(1));
    expect(region).toHaveTextContent('');
  });
});
