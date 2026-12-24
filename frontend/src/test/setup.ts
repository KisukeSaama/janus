import '@testing-library/jest-dom/vitest';
import { cleanup, configure } from '@testing-library/react';
import { afterEach, vi } from 'vitest';

// `findBy…` and `waitFor` already wait on the screen's state, never on a duration; their timeout is
// only what turns a hang into a failure. Testing Library's default of one second is a budget for
// the work in between, and that work is real: mounting a whole screen in jsdom (React in
// development mode, every icon, the translation tables) and settling its queries takes 0.8 to 1.3
// seconds for the slowest first render of a file on one and a half CPUs, measured with nothing
// else running. A CI runner with several jobs at once (load around 30 on 12 cores) stretches that
// four- to fivefold, and "Unable to find…" then reports a slow machine as a broken screen. Five
// seconds covers that slowdown; a screen that never shows what it should still fails, and says so.
configure({ asyncUtilTimeout: 5000 });

// jsdom keeps the document between tests in the same file; without this a query that should find
// one element finds the previous test's copy of it as well.
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
  document.cookie.split('; ').forEach((entry) => {
    const name = entry.split('=')[0];
    if (name) document.cookie = `${name}=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/`;
  });
});
