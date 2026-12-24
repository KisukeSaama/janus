/// <reference types="vitest/config" />
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

// The console proxies every surface the backend answers on. `/api` is the administration API it is
// built against; `/gateway` is proxied so the "send a test request" step can call the gateway the
// way a client service would, from the same origin, with no CORS exception to grant in development;
// `/oauth` is proxied so the exchange the guide documents can be tried from the same address.
export default defineConfig(({ mode }) => {
  const target = mode === 'docker' ? 'http://janus:8080' : 'http://localhost:8080';
  return {
    plugins: [react(), tailwindcss()],
    server: {
      host: '0.0.0.0',
      port: 5173,
      proxy: {
        // Anchored and with its slash: a bare `/api` prefix also captured the console's own `/apis`.
        '^/api/': { target, changeOrigin: true },
        '^/(?:[^/]+/)?gateway': { target, changeOrigin: true },
        '/oauth': { target, changeOrigin: true },
      },
    },
    // The console holds real decisions of its own — what counts as live, what needs attention, what
    // a failure says to the reader — and they are worth the same scrutiny as the backend's.
    test: {
      environment: 'jsdom',
      globals: true,
      setupFiles: './src/test/setup.ts',
      css: false,
      // Same reasoning as asyncUtilTimeout in src/test/setup.ts, for a whole test: the longest walk
      // through a flow (the setup wizard types about seventy characters, one render each) takes
      // about a second unloaded and passed the default five under a loaded runner. Fifteen seconds
      // is that fivefold slowdown on the slowest test, plus margin; a hang still fails.
      testTimeout: 15_000,
      include: ['src/**/*.test.{ts,tsx}'],
      coverage: {
        provider: 'v8',
        reporter: ['text-summary', 'lcov'],
        include: ['src/**/*.{ts,tsx}'],
        // Translation tables, type-only modules and the entry point assert nothing when covered.
        exclude: ['src/main.tsx', 'src/i18n/{en,fr}/**', 'src/api/types.ts', 'src/test/**', 'src/features/kit/**'],
        // A floor, not a target: about five points under where the suite stands, so that a screen
        // added with no test at all fails the build while ordinary changes do not. Raise the
        // figures as the gap closes rather than leaving it to a convention nobody enforces.
        thresholds: {
          statements: 88,
          lines: 89,
          branches: 83,
          functions: 85,
        },
      },
    },
  };
});
