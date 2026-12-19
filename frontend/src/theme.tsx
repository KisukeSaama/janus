import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from 'react';

/** What the reader chose. `system` follows the operating system, and is the default. */
export type ThemeChoice = 'system' | 'light' | 'dark';
export type Theme = 'light' | 'dark';

export const THEME_CHOICES: readonly ThemeChoice[] = ['system', 'light', 'dark'];

const STORAGE_KEY = 'janus.theme';
const DARK_QUERY = '(prefers-color-scheme: dark)';

export function readStoredChoice(): ThemeChoice {
  const stored = localStorage.getItem(STORAGE_KEY);
  return stored === 'light' || stored === 'dark' ? stored : 'system';
}

/** jsdom and very old browsers have no `matchMedia`; they read as light. */
const systemIsDark = () => typeof window.matchMedia === 'function' && window.matchMedia(DARK_QUERY).matches;

export const resolveTheme = (choice: ThemeChoice): Theme =>
  choice === 'system' ? (systemIsDark() ? 'dark' : 'light') : choice;

/** `--canvas` of each theme, as sRGB: a <meta> tag cannot read a custom property. */
const CHROME: Record<Theme, string> = { light: '#f7f8fa', dark: '#0e0f12' };

function apply(theme: Theme) {
  document.documentElement.dataset.theme = theme;
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content', CHROME[theme]);
}

type ThemeContext = { choice: ThemeChoice; theme: Theme; setChoice: (choice: ThemeChoice) => void };

const Context = createContext<ThemeContext | null>(null);

export function ThemeProvider({ children }: { children: ReactNode }) {
  const [choice, setChoiceState] = useState<ThemeChoice>(() => readStoredChoice());
  const [theme, setTheme] = useState<Theme>(() => resolveTheme(readStoredChoice()));

  useEffect(() => {
    apply(theme);
  }, [theme]);

  // While the choice is "system", a change of the system's own setting is followed live.
  useEffect(() => {
    if (choice !== 'system' || typeof window.matchMedia !== 'function') return;
    const list = window.matchMedia(DARK_QUERY);
    const follow = () => setTheme(list.matches ? 'dark' : 'light');
    list.addEventListener('change', follow);
    return () => list.removeEventListener('change', follow);
  }, [choice]);

  const setChoice = useCallback((next: ThemeChoice) => {
    if (next === 'system') localStorage.removeItem(STORAGE_KEY);
    else localStorage.setItem(STORAGE_KEY, next);
    setChoiceState(next);
    setTheme(resolveTheme(next));
  }, []);

  return <Context.Provider value={{ choice, theme, setChoice }}>{children}</Context.Provider>;
}

export function useTheme() {
  const value = useContext(Context);
  if (!value) throw new Error('useTheme must be used inside ThemeProvider');
  return value;
}
