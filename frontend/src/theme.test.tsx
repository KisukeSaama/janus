import { act, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { readStoredChoice, resolveTheme, ThemeProvider, useTheme } from './theme';

function Probe() {
  const { choice, theme, setChoice } = useTheme();
  return (
    <>
      <output>{`${choice}/${theme}`}</output>
      <button onClick={() => setChoice('dark')}>dark</button>
      <button onClick={() => setChoice('system')}>system</button>
    </>
  );
}

/** A system that prefers dark or light, and can change its mind while the console is open. */
function system(dark: boolean) {
  const listeners = new Set<() => void>();
  const list = {
    matches: dark,
    addEventListener: (_: string, listener: () => void) => listeners.add(listener),
    removeEventListener: (_: string, listener: () => void) => listeners.delete(listener),
  };
  vi.stubGlobal('matchMedia', () => list);
  return (next: boolean) => {
    list.matches = next;
    listeners.forEach((listener) => listener());
  };
}

beforeEach(() => localStorage.clear());
afterEach(() => vi.unstubAllGlobals());

describe('theme', () => {
  it('follows the system until the reader chooses', () => {
    system(true);
    expect(readStoredChoice()).toBe('system');
    expect(resolveTheme('system')).toBe('dark');

    render(<Probe />, { wrapper: ThemeProvider });
    expect(screen.getByRole('status')).toHaveTextContent('system/dark');
    expect(document.documentElement.dataset.theme).toBe('dark');
  });

  it('is light where the system states no preference', () => {
    render(<Probe />, { wrapper: ThemeProvider });
    expect(screen.getByRole('status')).toHaveTextContent('system/light');
    expect(document.documentElement.dataset.theme).toBe('light');
  });

  it('keeps a choice across visits, and forgets it when handed back to the system', () => {
    system(false);
    const { unmount } = render(<Probe />, { wrapper: ThemeProvider });
    act(() => screen.getByRole('button', { name: 'dark' }).click());
    expect(localStorage.getItem('janus.theme')).toBe('dark');
    expect(document.documentElement.dataset.theme).toBe('dark');
    unmount();

    render(<Probe />, { wrapper: ThemeProvider });
    expect(screen.getByRole('status')).toHaveTextContent('dark/dark');

    act(() => screen.getByRole('button', { name: 'system' }).click());
    expect(localStorage.getItem('janus.theme')).toBeNull();
    expect(document.documentElement.dataset.theme).toBe('light');
  });

  it('follows the system live while the choice is "system"', () => {
    const change = system(false);
    render(<Probe />, { wrapper: ThemeProvider });
    expect(document.documentElement.dataset.theme).toBe('light');
    act(() => change(true));
    expect(document.documentElement.dataset.theme).toBe('dark');
  });
});
