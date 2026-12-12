import { defineConfig, type Plugin } from 'vitest/config';
import { spacetimedbModuleTestPlugin } from 'spacetimedb/server/test-utils/vitest';

// Module unit tests run against an in-memory copy of SpacetimeDB's datastore.
// The plugin stands in for the `spacetime:sys` host imports, which only exist
// inside a real database. See https://spacetimedb.com/docs/how-to/unit-testing
export default defineConfig({
  plugins: [spacetimedbModuleTestPlugin() as unknown as Plugin],
  test: {
    name: 'module',
    environment: 'node',
  },
});
