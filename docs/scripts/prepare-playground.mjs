#!/usr/bin/env node
// Downloads and builds the files the interactive tutorial's playground loads
// into static/playground/. They are too large to commit (about 160 MB), so
// run this before `pnpm dev` or `pnpm build` when you want a working
// playground:
//
//   pnpm playground-assets
//
// The playground runs SpacetimeDB inside unkernel, a Linux kernel compiled to
// WebAssembly (https://github.com/pithings/unkernel). It needs:
//
// - spacetime.tar.gz: the aarch64 Linux release of the spacetime CLI and
//   server, as published on GitHub. The page decompresses it in the browser.
// - debian.erofs: the Debian image from the unkernel release that matches the
//   unkernel npm package. The page reads it lazily with range requests.
// - tutorial.tar.gz: the tutorial's starting TypeScript project, with its
//   node_modules installed, since the guest has no network.
//
// The script skips files that already match the pinned versions.

import { execFileSync } from 'node:child_process';
import { createWriteStream, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync, chmodSync, renameSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';

// The SpacetimeDB release the playground runs. Keep the CLI and the
// `spacetimedb` npm package on the same version.
const SPACETIME_VERSION = '2.17.0';

const docsDir = join(dirname(fileURLToPath(import.meta.url)), '..');
const outDir = join(docsDir, 'static', 'playground');
const unkernelVersion = JSON.parse(
  readFileSync(join(docsDir, 'node_modules', 'unkernel', 'package.json'), 'utf8')
).version;

const assets = {
  'spacetime.tar.gz': {
    version: SPACETIME_VERSION,
    url: `https://github.com/clockworklabs/SpacetimeDB/releases/download/v${SPACETIME_VERSION}/spacetime-aarch64-unknown-linux-gnu.tar.gz`,
  },
  'debian.erofs': {
    version: unkernelVersion,
    url: `https://github.com/pithings/unkernel/releases/download/v${unkernelVersion}/debian.erofs`,
  },
  'tutorial.tar.gz': {
    version: SPACETIME_VERSION,
    build: buildTutorialProject,
  },
};

const manifestPath = join(outDir, 'manifest.json');
const manifest = existsSync(manifestPath) ? JSON.parse(readFileSync(manifestPath, 'utf8')) : {};
mkdirSync(outDir, { recursive: true });

for (const [name, asset] of Object.entries(assets)) {
  const path = join(outDir, name);
  if (manifest[name] === asset.version && existsSync(path)) {
    console.log(`${name}: up to date (${asset.version})`);
    continue;
  }
  console.log(`${name}: preparing ${asset.version}`);
  if (asset.url) await download(asset.url, path);
  else await asset.build(path);
  manifest[name] = asset.version;
  writeFileSync(manifestPath, JSON.stringify(manifest, null, 2) + '\n');
}

async function download(url, path) {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`GET ${url}: ${res.status} ${res.statusText}`);
  await pipeline(Readable.fromWeb(res.body), createWriteStream(path + '.part'));
  renameSync(path + '.part', path);
}

// The project the reader starts from: the module's package.json and
// tsconfig.json, its dependencies, and an empty src/ (the page writes the
// editor's contents to src/index.ts).
async function buildTutorialProject(path) {
  const work = mkdtempSync(join(tmpdir(), 'stdb-playground-'));
  try {
    const project = join(work, 'tutorial');
    mkdirSync(join(project, 'src'), { recursive: true });
    writeFileSync(
      join(project, 'package.json'),
      JSON.stringify(
        {
          name: 'tutorial',
          private: true,
          type: 'module',
          dependencies: { spacetimedb: SPACETIME_VERSION },
        },
        null,
        2
      ) + '\n'
    );
    writeFileSync(
      join(project, 'tsconfig.json'),
      JSON.stringify(
        {
          compilerOptions: {
            strict: true,
            skipLibCheck: true,
            moduleResolution: 'bundler',
            target: 'ESNext',
            lib: ['ES2021', 'dom'],
            module: 'ESNext',
            isolatedModules: true,
            noEmit: true,
          },
          include: ['./**/*'],
        },
        null,
        2
      ) + '\n'
    );
    execFileSync('npm', ['install', '--ignore-scripts', '--no-audit', '--no-fund', '--no-package-lock'], {
      cwd: project,
      stdio: 'inherit',
    });
    // `spacetime build` type-checks with node_modules/.bin/tsc when it exists,
    // and warns when it doesn't. The guest has no Node.js to run the real
    // compiler, so this stand-in skips type-checking without the warning.
    const tsc = join(project, 'node_modules', '.bin', 'tsc');
    mkdirSync(dirname(tsc), { recursive: true });
    writeFileSync(
      tsc,
      '#!/bin/sh\n# The playground cannot run the TypeScript compiler, so it skips type-checking.\nexit 0\n'
    );
    chmodSync(tsc, 0o755);

    const tarArgs = ['-czf', path, '-C', work, 'tutorial'];
    // macOS tar otherwise adds extended attributes that GNU tar warns about.
    if (process.platform === 'darwin') tarArgs.unshift('--no-xattrs');
    execFileSync('tar', tarArgs, { env: { ...process.env, COPYFILE_DISABLE: '1' } });
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}
