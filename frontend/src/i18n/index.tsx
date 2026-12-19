import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react';

import * as format from '../lib/format';

import { en } from './en';
import { fr } from './fr';
import type { Messages } from './types';

export const LOCALES = ['en', 'fr'] as const;
export type Locale = (typeof LOCALES)[number];

export const LOCALE_NAMES: Record<Locale, string> = { en: 'English', fr: 'Français' };

export type Dictionary = typeof en;

const DICTIONARIES: Record<Locale, Messages<Dictionary>> = { en, fr };
const STORAGE_KEY = 'janus.locale';

type Paths<T> = {
  [K in keyof T & string]: T[K] extends string ? K : `${K}.${Paths<T[K]>}`;
}[keyof T & string];

/** Every message, plural variants included (`…#one`). `tc` takes the key without the suffix. */
export type MessageKey = Paths<Dictionary>;
/** The keys `tc` accepts: those that exist with an `#other` form. */
export type CountKey = MessageKey extends infer K ? (K extends `${infer Base}#other` ? Base : never) : never;
export type Params = Record<string, string | number>;

export type Translate = (key: MessageKey, params?: Params) => string;
export type TranslateCount = (key: CountKey, count: number, params?: Params) => string;

function read(dictionary: object, key: string): string | undefined {
  const value = key.split('.').reduce<unknown>((node, part) => {
    if (node && typeof node === 'object' && Object.hasOwn(node, part)) return (node as Record<string, unknown>)[part];
    return undefined;
  }, dictionary);
  return typeof value === 'string' ? value : undefined;
}

function fill(template: string, params?: Params): string {
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (match, name: string) => (name in params ? String(params[name]) : match));
}

function detect(): Locale {
  const stored = localStorage.getItem(STORAGE_KEY);
  if (stored && (LOCALES as readonly string[]).includes(stored)) return stored as Locale;
  const preferred = navigator.languages ?? [navigator.language];
  for (const tag of preferred) {
    const base = tag.slice(0, 2).toLowerCase();
    if ((LOCALES as readonly string[]).includes(base)) return base as Locale;
  }
  return 'en';
}

/** The translators for one locale, outside React: what the provider hands out, and what tests call. */
export function createTranslator(locale: Locale) {
  const dictionary = DICTIONARIES[locale];
  const plural = new Intl.PluralRules(locale);
  const t: Translate = (key, params) => fill(read(dictionary, key) ?? read(en, key) ?? key, params);
  const tc: TranslateCount = (key, count, params) => {
    const message =
      read(dictionary, `${key}#${plural.select(count)}`) ??
      read(dictionary, `${key}#other`) ??
      read(en, `${key}#other`) ??
      key;
    return fill(message, { count: format.formatNumber(count, locale), ...params });
  };
  /**
   * The label of a backend enum value kept under `group` (a key prefix such as `common.authType`),
   * with a readable fallback for a value this console does not know yet.
   */
  const tEnum = (group: string, value: string) =>
    read(dictionary, `${group}.${value}`) ?? read(en, `${group}.${value}`) ?? value.replaceAll('_', ' ').toLowerCase();
  return { t, tc, tEnum };
}

type I18n = ReturnType<typeof createTranslator> & {
  locale: Locale;
  setLocale: (locale: Locale) => void;
  /** 12 Mar 2026 */
  formatDate: (iso: string) => string;
  /** 12 Mar 2026, 14:05 */
  formatDateTime: (iso: string) => string;
  /** 14:05 */
  formatTime: (iso: string) => string;
  formatNumber: (value: number) => string;
  /** "3 months ago" / "il y a 3 mois"; "in 2 days" for a date ahead. */
  formatRelative: (iso: string) => string;
  /** 84 ms, 1.2 s */
  formatDuration: (millis: number) => string;
};

const Context = createContext<I18n | null>(null);

export function I18nProvider({ children }: { children: ReactNode }) {
  const [locale, setLocaleState] = useState<Locale>(() => detect());

  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  const setLocale = useCallback((next: Locale) => {
    localStorage.setItem(STORAGE_KEY, next);
    setLocaleState(next);
  }, []);

  const value = useMemo<I18n>(
    () => ({
      locale,
      setLocale,
      ...createTranslator(locale),
      formatDate: (iso) => format.formatDate(iso, locale),
      formatDateTime: (iso) => format.formatDateTime(iso, locale),
      formatTime: (iso) => format.formatTime(iso, locale),
      formatNumber: (n) => format.formatNumber(n, locale),
      formatRelative: (iso) => format.formatRelative(iso, locale),
      formatDuration: (ms) => format.formatDuration(ms, locale),
    }),
    [locale, setLocale],
  );

  return <Context.Provider value={value}>{children}</Context.Provider>;
}

export function useI18n(): I18n {
  const value = useContext(Context);
  if (!value) throw new Error('useI18n must be used inside I18nProvider');
  return value;
}

export type { Messages };
