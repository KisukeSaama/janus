import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';

import { renderWithProviders } from '../test/render';
import { Table, type Column } from './Table';

type Row = { id: string; name: string; calls: number; last: string | null };

const ROWS: Row[] = [
  { id: '1', name: 'billing-worker', calls: 12480, last: '2 minutes ago' },
  { id: '2', name: 'media-indexer', calls: 0, last: null },
];

const columns = (onAction = vi.fn()): Column<Row>[] => [
  { key: 'name', header: 'Name', cell: (row) => row.name },
  { key: 'calls', header: 'Calls', numeric: true, cell: (row) => row.calls },
  { key: 'last', header: 'Last call', cell: (row) => row.last },
  { key: 'actions', header: '', label: 'Actions', actions: true, cell: (row) => <button onClick={() => onAction(row.id)}>More</button> },
];

describe('Table', () => {
  it('is a named table whose numeric columns are right-aligned, head included', () => {
    renderWithProviders(<Table label="Services" columns={columns()} rows={ROWS} rowKey={(row) => row.id} />);
    const table = screen.getByRole('table', { name: 'Services' });
    expect(within(table).getByRole('columnheader', { name: 'Calls' })).toHaveClass('num');
    expect(within(table).getByRole('cell', { name: '12480' })).toHaveClass('num');
    expect(within(table).getByRole('columnheader', { name: 'Name' })).not.toHaveClass('num');
    // A column with no visible head is still named.
    expect(within(table).getByRole('columnheader', { name: 'Actions' })).toBeInTheDocument();
  });

  it('draws a muted dash for an empty value, and a zero as a zero', () => {
    renderWithProviders(<Table label="Services" columns={columns()} rows={ROWS} rowKey={(row) => row.id} />);
    const row = screen.getByRole('row', { name: /media-indexer/ });
    expect(within(row).getByRole('img', { name: 'None' })).toHaveTextContent('—');
    expect(within(row).getByRole('cell', { name: '0' })).toBeInTheDocument();
  });

  it('draws nothing, not a dash, where a row has no action to offer', () => {
    const cols: Column<Row>[] = [
      { key: 'name', header: 'Name', cell: (row) => row.name },
      { key: 'actions', header: '', label: 'Actions', actions: true, cell: (row) => row.calls > 0 && <button>More</button> },
    ];
    renderWithProviders(<Table label="Services" columns={cols} rows={ROWS} rowKey={(row) => row.id} />);
    const quiet = screen.getByRole('row', { name: /media-indexer/ });
    expect(within(quiet).queryByRole('img', { name: 'None' })).not.toBeInTheDocument();
    expect(within(quiet).queryByRole('button')).not.toBeInTheDocument();
    expect(within(screen.getByRole('row', { name: /billing-worker/ })).getByRole('button', { name: 'More' })).toBeInTheDocument();
  });

  it('opens a row on click and on Enter, but not when the click was on a control inside it', async () => {
    const onRowClick = vi.fn();
    const onAction = vi.fn();
    const user = userEvent.setup();
    renderWithProviders(
      <Table label="Services" columns={columns(onAction)} rows={ROWS} rowKey={(row) => row.id} onRowClick={onRowClick} />,
    );

    await user.click(screen.getByText('billing-worker'));
    expect(onRowClick).toHaveBeenCalledWith(ROWS[0]);

    const second = screen.getByRole('row', { name: /media-indexer/ });
    second.focus();
    await user.keyboard('{Enter}');
    expect(onRowClick).toHaveBeenLastCalledWith(ROWS[1]);

    onRowClick.mockClear();
    await user.click(within(second).getByRole('button', { name: 'More' }));
    expect(onAction).toHaveBeenCalledWith('2');
    expect(onRowClick).not.toHaveBeenCalled();
  });

  it('is not focusable row by row when rows lead nowhere', () => {
    renderWithProviders(<Table label="Services" columns={columns()} rows={ROWS} rowKey={(row) => row.id} />);
    expect(screen.getByRole('row', { name: /billing-worker/ })).not.toHaveAttribute('tabindex');
  });

  it('draws skeleton rows while loading, and the empty state when there is nothing', () => {
    const { rerender } = renderWithProviders(
      <Table label="Services" columns={columns()} rows={[]} rowKey={(row) => row.id} loading skeletonRows={3} empty={<p>Nothing yet</p>} />,
    );
    expect(screen.getByRole('table')).toHaveAttribute('aria-busy', 'true');
    expect(screen.getAllByRole('row')).toHaveLength(4);
    expect(screen.queryByText('Nothing yet')).not.toBeInTheDocument();

    rerender(<Table label="Services" columns={columns()} rows={[]} rowKey={(row) => row.id} empty={<p>Nothing yet</p>} />);
    expect(screen.getByText('Nothing yet')).toBeInTheDocument();
  });

  it('scrolls sideways inside its own container', () => {
    renderWithProviders(<Table label="Services" columns={columns()} rows={ROWS} rowKey={(row) => row.id} compact />);
    expect(screen.getByRole('table').parentElement).toHaveClass('table-scroll');
    expect(screen.getByRole('table')).toHaveClass('table-compact');
  });
});
