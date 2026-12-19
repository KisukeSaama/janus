import type { ReactNode } from 'react';
import { AlertTriangle, CircleAlert, CircleCheck, Info, type LucideIcon } from 'lucide-react';

import { useI18n } from '../i18n';

import { Button, ICON_SIZE, ICON_STROKE } from './Button';
import { cx } from './cx';

export type Tone = 'neutral' | 'success' | 'warning' | 'danger';

export type BadgeProps = { tone?: Tone; children: ReactNode; className?: string };

/** A status, in words, on a soft ground of its hue. Never the hue alone, never raw coloured text. */
export function Badge({ tone = 'neutral', children, className }: BadgeProps) {
  return <span className={cx('badge', tone !== 'neutral' && `badge-${tone}`, className)}>{children}</span>;
}

export type KpiCardProps = {
  label: string;
  /** Already formatted in the UI locale. */
  value: ReactNode;
  /** A small badge right of the figure. */
  delta?: ReactNode;
  /** The figure in the accent colour: the one key figure of a screen at most. */
  accent?: boolean;
  loading?: boolean;
};

export function KpiCard({ label, value, delta, accent, loading }: KpiCardProps) {
  return (
    <div className="kpi">
      <span className="t-label">{label}</span>
      {loading ? (
        <Skeleton className="h-8 w-16" />
      ) : (
        <span className="kpi-row">
          <span className={cx('t-kpi', accent && 'kpi-accent')}>{value}</span>
          {delta}
        </span>
      )}
    </div>
  );
}

/** Up to four KPI cards on one row, wrapping below. */
export function KpiGrid({ children }: { children: ReactNode }) {
  return <div className="kpi-grid">{children}</div>;
}

export type CardProps = {
  /** 15px/600, left of the header. Without a title there is no header. */
  title?: string;
  /** A neutral badge after the title: how many rows the card holds. */
  count?: number;
  /** The right slot of the header: a search, one action. */
  actions?: ReactNode;
  /** No padding around the body: for a table, which draws to the card's edges. */
  flush?: boolean;
  footer?: ReactNode;
  className?: string;
  children?: ReactNode;
  /** Names the card for assistive technology when it has no title. */
  'aria-label'?: string;
};

/** A surface with a border. Never inside another card. */
export function Card({ title, count, actions, flush, footer, className, children, ...rest }: CardProps) {
  const { formatNumber } = useI18n();
  return (
    <section className={cx('card', className)} aria-label={rest['aria-label'] ?? title}>
      {(title || actions) && (
        <header className="card-head">
          <div className="card-title">
            {title && <h2 className="t-section">{title}</h2>}
            {count !== undefined && <Badge>{formatNumber(count)}</Badge>}
          </div>
          {actions && <div className="card-actions">{actions}</div>}
        </header>
      )}
      {flush ? children : <div className="card-body">{children}</div>}
      {footer && <footer className="card-foot">{footer}</footer>}
    </section>
  );
}

/** A grey block the shape of what is loading. Size it with utilities: `className="h-5 w-40"`. */
export function Skeleton({ className }: { className?: string }) {
  return <span className={cx('skeleton', className)} aria-hidden="true" />;
}

/** Several lines of text loading. Announces itself once, as a whole. */
export function SkeletonLines({ lines = 3, label }: { lines?: number; label?: string }) {
  const { t } = useI18n();
  return (
    <div className="stack" role="status" aria-busy="true" aria-label={label ?? t('common.state.loading')}>
      {Array.from({ length: lines }, (_, index) => (
        <Skeleton key={index} className={index === lines - 1 ? 'w-1/2' : 'w-full'} />
      ))}
    </div>
  );
}

export type EmptyStateProps = {
  /** One sentence on what to do. */
  children: ReactNode;
  /** The primary action that does it. */
  action?: ReactNode;
};

export function EmptyState({ children, action }: EmptyStateProps) {
  return (
    <div className="state">
      <p className="state-text">{children}</p>
      {action}
    </div>
  );
}

export type ErrorStateProps = {
  /** Plain language, no technical code. Defaults to the generic sentence. */
  message?: string;
  onRetry?: () => void;
  retrying?: boolean;
};

export function ErrorState({ message, onRetry, retrying }: ErrorStateProps) {
  const { t } = useI18n();
  return (
    <div className="state" role="alert">
      <p className="state-text">{message ?? t('common.state.error')}</p>
      {onRetry && (
        <Button onClick={onRetry} loading={retrying}>
          {t('common.action.retry')}
        </Button>
      )}
    </div>
  );
}

const NOTE_ICON: Record<Tone, LucideIcon> = { neutral: Info, success: CircleCheck, warning: AlertTriangle, danger: CircleAlert };

export type NoteProps = {
  tone?: Tone;
  /** `alert` for a failure that just happened, `status` for an outcome, `note` for a standing warning. */
  role?: 'alert' | 'status' | 'note';
  children: ReactNode;
  className?: string;
};

/** A sentence that must not be missed, inline: a form's error, a warning beside a decision. */
export function Note({ tone = 'neutral', role, children, className }: NoteProps) {
  const Icon = NOTE_ICON[tone];
  return (
    <div className={cx('note', tone !== 'neutral' && `note-${tone}`, className)} role={role ?? (tone === 'danger' ? 'alert' : undefined)}>
      <Icon size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
      <div className="min-w-0">{children}</div>
    </div>
  );
}

export type DefinitionItem = { term: string; value: ReactNode };

/** Read-only facts: a muted term, its value. An empty value is a muted dash. */
export function DefinitionList({ items, className }: { items: DefinitionItem[]; className?: string }) {
  return (
    <dl className={cx('dl', className)}>
      {items.map((item) => (
        <div key={item.term} className="contents">
          <dt>{item.term}</dt>
          <dd>{isEmpty(item.value) ? <Dash /> : item.value}</dd>
        </div>
      ))}
    </dl>
  );
}

// eslint-disable-next-line react-refresh/only-export-components
export const isEmpty = (value: unknown) => value === null || value === undefined || value === '' || value === false;

/** The empty value of a table cell or a fact. */
export function Dash() {
  const { t } = useI18n();
  return (
    <span className="dash" role="img" aria-label={t('common.state.none')}>
      —
    </span>
  );
}

/** Extra fields behind a click: "Limits", "Advanced". Closed by default. */
export function Disclosure({ summary, defaultOpen, children }: { summary: string; defaultOpen?: boolean; children: ReactNode }) {
  return (
    <details className="disclosure" open={defaultOpen}>
      <summary>
        <ChevronMark />
        {summary}
      </summary>
      <div className="disclosure-body">{children}</div>
    </details>
  );
}

function ChevronMark() {
  return (
    <svg width={ICON_SIZE} height={ICON_SIZE} viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth={ICON_STROKE} aria-hidden="true">
      <path d="M6 4l4 4-4 4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}
