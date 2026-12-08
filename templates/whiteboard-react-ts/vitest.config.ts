import { defineConfig } from 'vitest/config';

// The module has its own tests and config.
export default defineConfig({
  test: {
    environment: 'node',
    include: ['src/**/*.test.ts'],
  },
});
