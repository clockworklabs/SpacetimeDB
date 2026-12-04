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
// - project.tar.gz: the starting TypeScript project, with its node_modules
//   installed, since the guest has no network.
// - spacetimedb-types.json: the `spacetimedb` package's type definitions, for
//   the editor's completions and type errors.
// - monaco/: the Monaco editor, served from the docs instead of a CDN.
//
// The script skips files that already match the pinned versions.

import { execFileSync } from 'node:child_process';
import {
  chmodSync,
  cpSync,
  createWriteStream,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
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
const versionOf = (pkg) =>
  JSON.parse(readFileSync(join(docsDir, 'node_modules', pkg, 'package.json'), 'utf8')).version;
const unkernelVersion = versionOf('unkernel');
const monacoVersion = versionOf('monaco-editor');

const assets = {
  'spacetime.tar.gz': {
    version: SPACETIME_VERSION,
    url: `https://github.com/clockworklabs/SpacetimeDB/releases/download/v${SPACETIME_VERSION}/spacetime-aarch64-unknown-linux-gnu.tar.gz`,
  },
  'debian.erofs': {
    version: unkernelVersion,
    url: `https://github.com/pithings/unkernel/releases/download/v${unkernelVersion}/debian.erofs`,
  },
  'project.tar.gz': {
    version: SPACETIME_VERSION,
    outputs: ['project.tar.gz', 'spacetimedb-types.json'],
    build: buildProject,
  },
  monaco: {
    version: monacoVersion,
    build: (path) => {
      rmSync(path, { recursive: true, force: true });
      cpSync(join(docsDir, 'node_modules', 'monaco-editor', 'min', 'vs'), join(path, 'vs'), { recursive: true });
    },
  },
};

const manifestPath = join(outDir, 'manifest.json');
const manifest = existsSync(manifestPath) ? JSON.parse(readFileSync(manifestPath, 'utf8')) : {};
mkdirSync(outDir, { recursive: true });

for (const [name, asset] of Object.entries(assets)) {
  const path = join(outDir, name);
  const outputs = (asset.outputs ?? [name]).map((o) => join(outDir, o));
  if (manifest[name] === asset.version && outputs.every((o) => existsSync(o))) {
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

// The project the playground starts from: the module's package.json and
// tsconfig.json, its dependencies, and an empty src/ (the page writes the
// editor's contents to src/index.ts). Also collects the `spacetimedb`
// package's type definitions for the editor.
async function buildProject(path) {
  const work = mkdtempSync(join(tmpdir(), 'stdb-playground-'));
  try {
    const project = join(work, 'playground');
    mkdirSync(join(project, 'src'), { recursive: true });
    writeFileSync(
      join(project, 'package.json'),
      JSON.stringify(
        {
          name: 'playground',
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

    writeFileSync(join(outDir, 'spacetimedb-types.json'), JSON.stringify(collectTypes(project)));

    const tarArgs = ['-czf', path, '-C', work, 'playground'];
    // macOS tar otherwise adds extended attributes that GNU tar warns about.
    if (process.platform === 'darwin') tarArgs.unshift('--no-xattrs');
    execFileSync('tar', tarArgs, { env: { ...process.env, COPYFILE_DISABLE: '1' } });
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

// The package's package.json and .d.ts files, keyed by their path under
// node_modules/spacetimedb. The framework bindings are left out, since a
// module never imports them.
function collectTypes(project) {
  const root = join(project, 'node_modules', 'spacetimedb');
  const skip = new Set(['angular', 'react', 'solid', 'svelte', 'tanstack', 'vue']);
  const files = { 'package.json': readFileSync(join(root, 'package.json'), 'utf8') };
  const walk = (dir, rel) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const relPath = rel ? `${rel}/${entry.name}` : entry.name;
      if (entry.isDirectory()) {
        if (rel === 'dist' && skip.has(entry.name)) continue;
        walk(join(dir, entry.name), relPath);
      } else if (entry.name.endsWith('.d.ts')) {
        files[relPath] = readFileSync(join(dir, entry.name), 'utf8');
      }
    }
  };
  walk(join(root, 'dist'), 'dist');
  return files;
}
