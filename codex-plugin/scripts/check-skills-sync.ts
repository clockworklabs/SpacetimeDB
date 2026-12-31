#!/usr/bin/env node
// Checks that each plugin's skills copy matches the repository's skills/ directory
// the copies cannot be symlinks, plugin installers materialize the payload without
// following symlinks, so a symlinked skills directory installs empty
//
// Usage:
//   node codex-plugin/scripts/check-skills-sync.ts         exit 1 on drift
//   node codex-plugin/scripts/check-skills-sync.ts --fix   resync the copies from skills/
//
// Runs directly on Node 22.18+ via native type stripping, no build step needed.

import { promises as fs } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot: string = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  '../..'
);
const source: string = path.join(repoRoot, 'skills');
const copies: string[] = [
  'codex-plugin/plugins/spacetimedb/skills',
  'claude-plugin/plugins/spacetimedb/skills',
];

function symlinkError(abs: string): Error {
  return new Error(
    `${path.relative(repoRoot, abs)} is a symlink, plugin installers do not follow symlinks`
  );
}

async function walk(dir: string, base: string = dir): Promise<string[]> {
  if ((await fs.lstat(dir)).isSymbolicLink()) throw symlinkError(dir);

  const out: string[] = [];
  for (const entry of await fs.readdir(dir, { withFileTypes: true })) {
    const abs = path.join(dir, entry.name);
    if (entry.isSymbolicLink()) throw symlinkError(abs);
    if (entry.isDirectory()) out.push(...(await walk(abs, base)));
    else out.push(path.relative(base, abs));
  }
  return out.sort();
}

async function main(): Promise<void> {
  const fix = process.argv.includes('--fix');
  const sourceFiles = await walk(source);
  const drift: string[] = [];

  for (const relCopy of copies) {
    const copy = path.join(repoRoot, relCopy);

    if (fix) {
      await fs.rm(copy, { recursive: true, force: true });
      await fs.cp(source, copy, { recursive: true });
      console.log(`synced skills/ -> ${relCopy}`);
    }

    const copyFiles = await walk(copy);

    for (const file of sourceFiles) {
      if (!copyFiles.includes(file)) {
        drift.push(`${relCopy}: missing from copy: ${file}`);
      } else {
        const [a, b] = await Promise.all([
          fs.readFile(path.join(source, file)),
          fs.readFile(path.join(copy, file)),
        ]);
        if (!a.equals(b)) drift.push(`${relCopy}: differs: ${file}`);
      }
    }
    for (const file of copyFiles) {
      if (!sourceFiles.includes(file)) {
        drift.push(`${relCopy}: extraneous in copy: ${file}`);
      }
    }
  }

  if (drift.length > 0) {
    console.error('plugin skills are out of sync with skills/:');
    for (const line of drift) console.error(`  ${line}`);
    console.error(
      '\nrun: node codex-plugin/scripts/check-skills-sync.ts --fix'
    );
    process.exit(1);
  }
  console.log(
    `skills in sync (${sourceFiles.length} files, ${copies.length} copies)`
  );
}

main().catch((err: unknown) => {
  console.error(err);
  process.exit(1);
});
