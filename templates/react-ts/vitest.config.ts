import { defineConfig } from 'vitest/config';

// `pnpm test` runs two sets of tests:
//  - client: the React app's tests in `src/`, which need no server;
//  - module: the server module's unit tests, configured by
//    `spacetimedb/vitest.config.ts`.
export default defineConfig({
  test: {
    projects: [
      {
        extends: './vite.config.ts',
        test: {
          name: 'client',
          include: ['src/**/*.test.{ts,tsx}'],
          environment: 'node',
        },
      },
      'spacetimedb',
    ],
  },
});
