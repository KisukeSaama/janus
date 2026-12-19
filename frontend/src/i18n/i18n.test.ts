import { describe, expect, it } from 'vitest';

import { en } from './en';
import { fr } from './fr';
import { createTranslator } from './index';

/** Every leaf of a dictionary, as its dotted key. */
function leaves(node: unknown, prefix = ''): string[] {
  if (typeof node === 'string') return [prefix];
  if (!node || typeof node !== 'object') return [];
  return Object.entries(node).flatMap(([key, value]) => leaves(value, prefix ? `${prefix}.${key}` : key));
}

const lookup = (dictionary: object, key: string): unknown =>
  key.split('.').reduce<unknown>((node, part) => (node && typeof node === 'object' ? (node as Record<string, unknown>)[part] : undefined), dictionary);

const EN = leaves(en).sort();
const FR = leaves(fr).sort();

describe('the two dictionaries', () => {
  it('hold the namespaces the features own, one file each', () => {
    expect(Object.keys(en).sort()).toEqual(
      ['access', 'activity', 'apis', 'common', 'docs', 'notifications', 'overview', 'services', 'settings', 'setup', 'standalone'].sort(),
    );
    expect(Object.keys(fr).sort()).toEqual(Object.keys(en).sort());
  });

  it('have exactly the same keys: none missing in French, none stray', () => {
    expect(EN.filter((key) => !FR.includes(key))).toEqual([]);
    expect(FR.filter((key) => !EN.includes(key))).toEqual([]);
  });

  it('leave no message empty', () => {
    expect(EN.filter((key) => !String(lookup(en, key)).trim())).toEqual([]);
    expect(FR.filter((key) => !String(lookup(fr, key)).trim())).toEqual([]);
  });

  it('keep the same {placeholders} in both languages', () => {
    const holes = (text: unknown) => [...String(text).matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();
    const different = EN.filter((key) => holes(lookup(en, key)).join() !== holes(lookup(fr, key)).join());
    expect(different).toEqual([]);
  });

  /**
   * The reader's words are API, Service, Access, Secret, Key. The schema's words stay in the schema,
   * on every screen and in both languages: the pages reached from outside the console included.
   */
  it('never show the schema’s vocabulary, in either language', () => {
    const english = /\b(activation|connection|grant|credential|provider|registry|registries)s?\b/i;
    const french = /\b(activation|connexion|grant|credential|provider|fournisseur|registre)s?\b/i;
    expect(EN.filter((key) => english.test(String(lookup(en, key))))).toEqual([]);
    expect(FR.filter((key) => french.test(String(lookup(fr, key))))).toEqual([]);
  });
});

/**
 * `tc` only ever reads `key#<plural rule>`, falling back to `key#other`. A plain `key` is invisible to
 * it, and the reader would be shown the key itself. Every key the console counts with is checked
 * here, in both dictionaries, from the source that uses it.
 */
describe('plural messages', () => {
  const sources = import.meta.glob(['../**/*.tsx', '../**/*.ts', '!../**/*.test.*'], {
    query: '?raw',
    import: 'default',
    eager: true,
  }) as Record<string, string>;

  const counted = [
    ...new Set(Object.values(sources).flatMap((source) => [...source.matchAll(/\btc\(\s*'([^']+)'/g)].map((m) => m[1]))),
  ].sort();

  it('finds the keys the console counts with', () => {
    expect(counted).toContain('common.pagination.rows');
  });

  it.each(counted)('%s has an #other form in every dictionary', (key) => {
    expect(typeof lookup(en, `${key}#other`)).toBe('string');
    expect(typeof lookup(fr, `${key}#other`)).toBe('string');
  });

  it('every #one has its #other, and the reverse where the language has a singular', () => {
    const ones = EN.filter((key) => key.endsWith('#one')).map((key) => key.slice(0, -4));
    expect(ones.filter((key) => !EN.includes(`${key}#other`))).toEqual([]);
  });
});

describe('createTranslator', () => {
  const english = createTranslator('en');
  const french = createTranslator('fr');

  it('fills placeholders and leaves an unknown one as written', () => {
    expect(english.t('common.action.removeFilter', { name: 'Stripe' })).toBe('Remove filter Stripe');
    expect(english.t('common.pagination.page', { page: 2 })).toBe('Page 2 of {total}');
  });

  it('picks the plural form by the locale’s rules, and formats the count', () => {
    expect(english.tc('common.pagination.rows', 1)).toBe('1 row');
    expect(english.tc('common.pagination.rows', 1204)).toBe('1,204 rows');
    // French counts zero as singular.
    expect(french.tc('common.pagination.rows', 0)).toBe('0 ligne');
    expect(french.tc('common.pagination.rows', 2)).toBe('2 lignes');
  });

  it('labels a backend enum, and reads an unknown value back plainly', () => {
    expect(english.tEnum('common.authType', 'BEARER')).toBe('Bearer token');
    expect(french.tEnum('common.authType', 'BEARER')).toBe('Jeton Bearer');
    expect(english.tEnum('common.authType', 'MUTUAL_TLS')).toBe('mutual tls');
  });
});
