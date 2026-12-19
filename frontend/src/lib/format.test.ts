import { describe, expect, it } from 'vitest';

import { formatDate, formatDateTime, formatDuration, formatNumber, formatRelative } from './format';

const NOW = new Date('2026-12-19T12:00:00Z').getTime();
const ago = (ms: number) => new Date(NOW - ms).toISOString();
const DAY = 86_400_000;

describe('formatters', () => {
  it('writes numbers the way the locale groups them', () => {
    expect(formatNumber(12480, 'en')).toBe('12,480');
    expect(formatNumber(12480, 'fr').replace(/\s/g, ' ')).toBe('12 480');
  });

  it('writes a date in the locale, and nothing for a value that is not one', () => {
    expect(formatDate('2026-03-12T10:00:00Z', 'en')).toMatch(/12 Mar 2026|Mar 12, 2026/);
    expect(formatDate('2026-03-12T10:00:00Z', 'fr')).toMatch(/12 mars 2026/);
    expect(formatDateTime('2026-03-12T10:00:00Z', 'en')).toMatch(/2026.*\d{2}:\d{2}/);
    expect(formatDate('not a date', 'en')).toBe('');
  });

  it('picks the largest unit that reads naturally, behind and ahead', () => {
    expect(formatRelative(ago(3 * DAY), 'en', NOW)).toBe('3 days ago');
    expect(formatRelative(ago(3 * DAY), 'fr', NOW)).toBe('il y a 3 jours');
    expect(formatRelative(ago(-2 * DAY - 1000), 'en', NOW)).toBe('in 2 days');
    expect(formatRelative(ago(95 * DAY), 'en', NOW)).toBe('3 months ago');
    expect(formatRelative(ago(5 * 60_000), 'en', NOW)).toBe('5 minutes ago');
    expect(formatRelative(ago(10_000), 'en', NOW)).toBe('now');
    expect(formatRelative('', 'en', NOW)).toBe('');
  });

  it('writes a duration in milliseconds, then in seconds', () => {
    expect(formatDuration(84, 'en')).toBe('84 ms');
    expect(formatDuration(1240, 'en')).toBe('1.2 sec');
  });
});
