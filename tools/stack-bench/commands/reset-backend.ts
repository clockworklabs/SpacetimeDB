#!/usr/bin/env node

import { resetBackend } from '../src/stacks/backend-reset.js';
import { redactCredentials } from '../src/evidence/diagnostic-sanitizer.js';

const [backend] = process.argv.slice(2);
if (!backend) throw new Error('usage: node dist/commands/reset-backend.js <backend>');

Promise.resolve().then(() => resetBackend({ backend })).then(result => {
  console.log(result);
}).catch(error => {
  const childOutput = [error?.stderr, error?.stdout]
    .filter(value => value !== undefined && value !== null && String(value).trim())
    .map(value => String(value).trim()).join('\n');
  if (childOutput) console.error(redactCredentials(childOutput).slice(-2000));
  console.error(redactCredentials(error.stack ?? error.message));
  process.exitCode = 1;
});
