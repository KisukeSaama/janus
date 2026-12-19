/**
 * Numbers, dates and durations in the reader's locale. Pure, so they are tested without React;
 * `useI18n()` hands out the same functions already bound to the active locale.
 */

const cache = new Map<string, Intl.DateTimeFormat>();

function dateFormat(locale: string, name: string, options: Intl.DateTimeFormatOptions) {
  const key = `${locale}:${name}`;
  let found = cache.get(key);
  if (!found) {
    found = new Intl.DateTimeFormat(locale, options);
    cache.set(key, found);
  }
  return found;
}

const valid = (iso: string) => !Number.isNaN(new Date(iso).getTime());

/** 12 Mar 2026 */
export function formatDate(iso: string, locale: string): string {
  if (!valid(iso)) return '';
  return dateFormat(locale, 'date', { year: 'numeric', month: 'short', day: 'numeric' }).format(new Date(iso));
}

/** 12 Mar 2026, 14:05 */
export function formatDateTime(iso: string, locale: string): string {
  if (!valid(iso)) return '';
  return dateFormat(locale, 'datetime', {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  }).format(new Date(iso));
}

/** 14:05 */
export function formatTime(iso: string, locale: string): string {
  if (!valid(iso)) return '';
  return dateFormat(locale, 'time', { hour: '2-digit', minute: '2-digit', hour12: false }).format(new Date(iso));
}

export function formatNumber(value: number, locale: string): string {
  return new Intl.NumberFormat(locale).format(value);
}

const UNITS: [Intl.RelativeTimeFormatUnit, number][] = [
  ['year', 365 * 86_400],
  ['month', 30 * 86_400],
  ['day', 86_400],
  ['hour', 3_600],
  ['minute', 60],
];

/**
 * "3 months ago", "in 2 days", "il y a 5 minutes": the largest unit that still reads naturally, in
 * either direction. Anything under a minute is "now".
 */
export function formatRelative(iso: string, locale: string, now = Date.now()): string {
  if (!valid(iso)) return '';
  const relative = new Intl.RelativeTimeFormat(locale, { numeric: 'auto' });
  const seconds = (new Date(iso).getTime() - now) / 1000;
  const magnitude = Math.abs(seconds);
  for (const [unit, size] of UNITS) {
    if (magnitude >= size) return relative.format(Math.sign(seconds) * Math.floor(magnitude / size), unit);
  }
  return relative.format(0, 'second');
}

/** 84 ms under a second, 1.2 s above. */
export function formatDuration(millis: number, locale: string): string {
  if (millis < 1000) {
    return new Intl.NumberFormat(locale, { style: 'unit', unit: 'millisecond', maximumFractionDigits: 0 }).format(millis);
  }
  return new Intl.NumberFormat(locale, { style: 'unit', unit: 'second', maximumFractionDigits: 1 }).format(millis / 1000);
}
