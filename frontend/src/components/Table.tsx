import type { KeyboardEvent, MouseEvent, ReactNode } from 'react';

import { useI18n } from '../i18n';

import { Dash, isEmpty, Skeleton } from './Display';
import { cx } from './cx';

export type Column<Row> = {
  /** Stable, unique within the table. */
  key: string;
  /** The column head. Empty for a column of row actions (then set `label`). */
  header: string;
  /** The accessible name of a column whose head is empty. */
  label?: string;
  /** What the cell shows. Null, undefined or '' draws the muted dash. */
  cell: (row: Row) => ReactNode;
  /** Right-aligned, tabular figures: counts, durations, amounts. */
  numeric?: boolean;
  /**
   * A column of row actions: right-aligned, as narrow as its content, never triggers the row. A row
   * with no action of its own returns nothing and the cell stays blank: that is not a missing value.
   */
  actions?: boolean;
};

export type TableProps<Row> = {
  /** Names the table for assistive technology. */
  label: string;
  columns: Column<Row>[];
  rows: Row[];
  rowKey: (row: Row) => string;
  /** Makes the whole row clickable, by mouse and by Enter. */
  onRowClick?: (row: Row) => void;
  /** 40px rows instead of 48px. */
  compact?: boolean;
  /** Draws skeleton rows in place of `rows`. */
  loading?: boolean;
  skeletonRows?: number;
  /** Shown under the head when there are no rows: an EmptyState. */
  empty?: ReactNode;
};

/** Whether a click landed on something with a behaviour of its own inside the row. */
const interactive = (target: EventTarget) => target instanceof Element && target.closest('a, button, input, select, label, [role="menu"]');

/**
 * The console's one table: 36px head, 48px rows, horizontal separators only, text left and figures
 * right. It scrolls sideways inside its card when the page is too narrow for it.
 */
export function Table<Row>({ label, columns, rows, rowKey, onRowClick, compact, loading, skeletonRows = 5, empty }: TableProps<Row>) {
  const { t } = useI18n();

  const click = (row: Row) => (event: MouseEvent) => {
    if (!interactive(event.target)) onRowClick?.(row);
  };
  const key = (row: Row) => (event: KeyboardEvent) => {
    if (event.key === 'Enter' && event.target === event.currentTarget) onRowClick?.(row);
  };

  return (
    <div className="table-scroll">
      <table className={cx('table', compact && 'table-compact')} aria-label={label} aria-busy={loading || undefined}>
        <thead>
          <tr>
            {columns.map((column) => (
              <th key={column.key} scope="col" className={cx(column.numeric && 'num', column.actions && 'cell-actions')}>
                {column.header || <span className="sr-only">{column.label}</span>}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {loading
            ? Array.from({ length: skeletonRows }, (_, index) => (
                <tr key={index}>
                  {columns.map((column, position) => (
                    <td key={column.key}>
                      {position === 0 && index === 0 && <span className="sr-only">{t('common.state.loading')}</span>}
                      <Skeleton className={position === 0 ? 'w-40' : 'w-16'} />
                    </td>
                  ))}
                </tr>
              ))
            : rows.map((row) => (
                <tr
                  key={rowKey(row)}
                  data-clickable={onRowClick ? '' : undefined}
                  tabIndex={onRowClick ? 0 : undefined}
                  onClick={onRowClick ? click(row) : undefined}
                  onKeyDown={onRowClick ? key(row) : undefined}
                >
                  {columns.map((column) => {
                    const content = column.cell(row);
                    return (
                      <td key={column.key} className={cx(column.numeric && 'num', column.actions && 'cell-actions')}>
                        {isEmpty(content) ? column.actions ? null : <Dash /> : content}
                      </td>
                    );
                  })}
                </tr>
              ))}
        </tbody>
      </table>
      {!loading && rows.length === 0 && empty}
    </div>
  );
}
