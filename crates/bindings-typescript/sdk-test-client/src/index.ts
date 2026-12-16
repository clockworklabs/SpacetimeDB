// Entry point: `node dist/index.js <subcommand>`, with the same subcommand names as
// `sdks/rust/tests/test-client`. The SDK test harness sets the server URL and database name.

import { dbNameFromEnv } from './common.js';
import { HANDLERS } from './test_handlers.js';
import { fatal } from './test_counter.js';

async function main(): Promise<void> {
  const test = process.argv[2];
  if (test === undefined) {
    throw new Error(
      'Pass a test name as a command-line argument to the test client'
    );
  }
  const handler = HANDLERS[test];
  if (handler === undefined) {
    throw new Error(`Unknown test: ${test}`);
  }
  await handler(dbNameFromEnv());
}

main().then(
  // Open connections keep Node running, so exit explicitly once the test has finished.
  () => process.exit(0),
  error => fatal(error)
);
