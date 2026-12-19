import { describe, expect, it } from 'vitest';

import { en } from './en';
import { fr } from './fr';

/**
 * `tc` only ever reads `key#<plural rule>`, falling back to `key#other`. A plain `key` is invisible to
 * it, and the reader is shown the key itself — which is how the notifications button came to be
 * announced as "Notifications, notifications.unread". Every key the console counts with is checked
 * here, in both dictionaries, from the source that uses it.
 */
const sources = import.meta.glob(['../**/*.tsx', '../**/*.ts', '!../**/*.test.*'], {
  query: '?raw',
  import: 'default',
  eager: true,
}) as Record<string, string>;

function lookup(dictionary: object, key: string): unknown {
  return key.split('.').reduce<unknown>(
    (node, part) => (node && typeof node === 'object' ? (node as Record<string, unknown>)[part] : undefined),
    dictionary,
  );
}

const counted = [
  ...new Set(Object.values(sources).flatMap((source) => [...source.matchAll(/\btc\(\s*'([^']+)'/g)].map((m) => m[1]))),
].sort();

describe('plural messages', () => {
  it('finds the keys the console counts with', () => {
    expect(counted).toContain('notifications.unread');
  });

  it.each(counted)('%s has an #other form in every dictionary', (key) => {
    expect(typeof lookup(en, `${key}#other`)).toBe('string');
    expect(typeof lookup(fr, `${key}#other`)).toBe('string');
  });
});
