import { createContext, useContext, useEffect, type ReactNode } from 'react';
import { Check, ChevronLeft, ChevronRight, Copy } from 'lucide-react';

import { useCopy } from '../hooks/useCopy';
import { useI18n } from '../i18n';

import { IconButton, Link, ICON_SIZE, ICON_STROKE } from './Button';
import { cx } from './cx';

/**
 * What the shell puts in every page header, right of the primary action: the notifications bell.
 * The shell provides it; a page rendered alone (a test, a standalone screen) has none.
 */
const HeaderSlot = createContext<ReactNode>(null);

export function PageHeaderSlotProvider({ slot, children }: { slot: ReactNode; children: ReactNode }) {
  return <HeaderSlot.Provider value={slot}>{children}</HeaderSlot.Provider>;
}

export type PageHeaderProps = {
  /** The noun of what is shown. 20px/600. Also becomes the document title. */
  title: string;
  /** Right of the title on a detail page: the state badge. */
  badge?: ReactNode;
  /** The way back from a detail page to its list. */
  back?: { label: string; to: string };
  /** The ONE primary action of the screen, plus at most an actions menu beside it. */
  action?: ReactNode;
};

/** The first thing on every page. No paragraph under the title. */
export function PageHeader({ title, badge, back, action }: PageHeaderProps) {
  const slot = useContext(HeaderSlot);
  const { t } = useI18n();

  useEffect(() => {
    document.title = `${title} · ${t('common.product')}`;
  }, [title, t]);

  return (
    <header>
      {back && (
        <Link to={back.to} className="page-back">
          <ChevronLeft size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
          {back.label}
        </Link>
      )}
      <div className="page-head">
        <div className="page-head-title">
          <h1 className="t-page">{title}</h1>
          {badge}
        </div>
        {(action || slot) && (
          <div className="page-head-actions">
            {action}
            {slot}
          </div>
        )}
      </div>
    </header>
  );
}

/** The page's column: 32px padding, 1280px at most, 24px between sections. One per route. */
export function Page({ children, read }: { children: ReactNode; /** A 72ch reading measure, for documentation. */ read?: boolean }) {
  return <div className={cx('page', read && 'page-read')}>{children}</div>;
}

/** A group of cards 16px apart. Sections themselves sit 24px apart inside a Page. */
export function Section({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cx('section', className)}>{children}</div>;
}

/** The row above a table: search first, filters next, the primary action at the end (`ToolbarEnd`). */
export function Toolbar({ children }: { children: ReactNode }) {
  return <div className="toolbar">{children}</div>;
}

export function ToolbarEnd({ children }: { children: ReactNode }) {
  return <div className="toolbar-end">{children}</div>;
}

export type PaginationProps = {
  /** Zero-based. */
  page: number;
  totalPages: number;
  /** How many rows in all, shown on the left. */
  total?: number;
  onChange: (page: number) => void;
};

/** Under a table that does not fit one page. Draws nothing when there is only one. */
export function Pagination({ page, totalPages, total, onChange }: PaginationProps) {
  const { t, tc } = useI18n();
  if (totalPages <= 1) return null;
  return (
    <nav className="pagination" aria-label={t('common.pagination.label')}>
      <span className="t-meta">
        {total !== undefined && `${tc('common.pagination.rows', total)} · `}
        {t('common.pagination.page', { page: page + 1, total: totalPages })}
      </span>
      <span className="pagination-buttons">
        <IconButton icon={ChevronLeft} label={t('common.pagination.previous')} variant="secondary" disabled={page <= 0} onClick={() => onChange(page - 1)} />
        <IconButton
          icon={ChevronRight}
          label={t('common.pagination.next')}
          variant="secondary"
          disabled={page >= totalPages - 1}
          onClick={() => onChange(page + 1)}
        />
      </span>
    </nav>
  );
}

function CopyButton({ value, label }: { value: string; label?: string }) {
  const { t } = useI18n();
  const [copied, copy] = useCopy();
  return (
    <>
      <IconButton icon={copied ? Check : Copy} label={label ?? t('common.action.copy')} onClick={() => void copy(value)} />
      <span className="sr-only" role="status">
        {copied ? t('common.action.copied') : ''}
      </span>
    </>
  );
}

export type CopyFieldProps = {
  /** The value shown and copied: an address, an identifier, a key shown once. */
  value: string;
  /** Names the copy button when several sit on one screen: "Copy the gateway URL". */
  copyLabel?: string;
  className?: string;
};

/** One line of monospace with its copy button. Put it in a `Field` to give it a label. */
export function CopyField({ value, copyLabel, className }: CopyFieldProps) {
  return (
    <div className={cx('copyfield', className)}>
      <code>{value}</code>
      <CopyButton value={value} label={copyLabel} />
    </div>
  );
}

export type CodeBlockProps = { code: string; copyLabel?: string; className?: string };

/** Several lines of code with a copy button in the corner. Scrolls sideways, never wraps. */
export function CodeBlock({ code, copyLabel, className }: CodeBlockProps) {
  return (
    <div className={cx('codeblock', className)}>
      <pre tabIndex={0}>
        <code>{code}</code>
      </pre>
      <CopyButton value={code} label={copyLabel} />
    </div>
  );
}
