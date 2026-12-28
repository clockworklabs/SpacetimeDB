import assert from 'node:assert/strict';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync,
  symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { adoptRecordedSourceIdentity, assertAppSourceIdentity, assertPlainAppSourceTree, hashAppSource,
  matchRecordedSourceIdentity, resetAppToSource, restoreAppSource, seedAppSource, snapshotAppSource, SOURCE_IDENTITY_RULE_VARIABLE }
  from '../src/runtime/source-snapshot.js';

const TOOL_CACHES = ['.apt', '.cache', '.debroot', '.libs', '.npm-cache', '.pw-browsers', '.pwcache'];

const put = (path: string, content: string): void => {
  mkdirSync(join(path, '..'), { recursive: true });
  writeFileSync(path, content);
};

test('source rollback is layout-independent and preserves watched directories and nested dependencies', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-source-snapshot-'));
  const app = join(root, 'app');
  const snapshot = join(root, 'snapshot');
  const client = join(app, 'ui', 'src');
  put(join(client, 'App.tsx'), 'export const value = "good";\n');
  put(join(app, 'functions', 'handler.mjs'), 'export default "original";\n');
  put(join(app, 'backend', 'spacetimedb', 'node_modules', 'dep', 'index.js'), 'dependency\n');
  put(join(app, 'BUG_REPORT.md'), 'current harness report\n');
  put(join(app, 'bug-report-quality.json'), '{}\n');
  put(join(app, '.read-guard-settings.json'), '{}\n');
  put(join(app, '.stack-bench-backend'), 'mongodb\n');
  put(join(app, '.prompt-build-l1.md'), 'prompt\n');
  put(join(app, '.session-fix-l1.json'), '{}\n');
  put(join(app, 'ui', 'dist', 'bundle.js'), 'compiled\n');
  put(join(app, 'ui', 'src', 'module_bindings', 'index.ts'), 'generated\n');
  put(join(app, 'server.log'), 'server output\n');
  put(join(app, '.server.pid'), '100\n');
  put(join(app, 'ui', 'vite.log'), 'client output\n');
  put(join(app, 'src', 'stack-bench', 'runtime.ts'), 'export const owned = true;\n');
  put(join(app, 'src', 'server.txt'), 'model-authored input\n');
  put(join(app, 'ui', 'tsconfig.tsbuildinfo'), 'compiler cache\n');
  for (const directory of TOOL_CACHES) put(join(app, directory, 'tool-artifact'), 'not application source\n');

  const watchedDirectoryIdentity = statSync(client).ino;
  snapshotAppSource(app, snapshot);

  assert.equal(existsSync(join(snapshot, 'backend', 'spacetimedb', 'node_modules')), false);
  assert.equal(existsSync(join(snapshot, 'BUG_REPORT.md')), false);
  for (const file of ['bug-report-quality.json', '.read-guard-settings.json',
    '.stack-bench-backend', '.prompt-build-l1.md',
    '.session-fix-l1.json']) {
    assert.equal(existsSync(join(snapshot, file)), true);
  }
  assert.equal(existsSync(join(snapshot, 'ui', 'dist')), false);
  assert.equal(existsSync(join(snapshot, 'ui', 'src', 'module_bindings')), true);
  assert.equal(existsSync(join(snapshot, 'server.log')), false);
  assert.equal(existsSync(join(snapshot, '.server.pid')), false);
  // Logs are runtime output at any depth.
  assert.equal(existsSync(join(snapshot, 'ui', 'vite.log')), false);
  assert.equal(existsSync(join(snapshot, 'src', 'stack-bench', 'runtime.ts')), true);
  assert.equal(existsSync(join(snapshot, 'src', 'server.txt')), true);
  assert.equal(existsSync(join(snapshot, 'ui', 'tsconfig.tsbuildinfo')), false);
  for (const directory of TOOL_CACHES) assert.equal(existsSync(join(snapshot, directory)), false, directory);

  put(join(client, 'App.tsx'), 'export const value = "bad fix";\n');
  put(join(client, 'introduced.ts'), 'remove me\n');
  put(join(app, 'functions', 'handler.mjs'), 'broken\n');
  put(join(app, 'new-layout', 'bad-source.js'), 'remove me\n');
  put(join(app, 'new-layout', 'node_modules', 'installed', 'index.js'), 'keep me\n');
  put(join(app, 'ui', 'dist', 'stale.js'), 'remove me\n');
  put(join(app, 'ui', 'src', 'module_bindings', 'new.ts'), 'stale binding\n');
  put(join(app, 'BUG_REPORT.md'), 'latest harness report\n');
  put(join(app, 'bug-report-quality.json'), '{"latest":true}\n');
  put(join(app, 'server.log'), 'new server output\n');
  put(join(app, '.server.pid'), '200\n');
  put(join(app, 'ui', 'vite.log'), 'new client output\n');

  restoreAppSource(snapshot, app);

  assert.equal(readFileSync(join(client, 'App.tsx'), 'utf8'), 'export const value = "good";\n');
  assert.equal(readFileSync(join(app, 'functions', 'handler.mjs'), 'utf8'), 'export default "original";\n');
  assert.equal(existsSync(join(client, 'introduced.ts')), false);
  assert.equal(existsSync(join(app, 'new-layout', 'bad-source.js')), false);
  assert.equal(readFileSync(join(app, 'new-layout', 'node_modules', 'installed', 'index.js'), 'utf8'), 'keep me\n');
  assert.equal(readFileSync(join(app, 'backend', 'spacetimedb', 'node_modules', 'dep', 'index.js'), 'utf8'), 'dependency\n');
  assert.equal(existsSync(join(app, 'ui', 'dist')), false);
  assert.equal(existsSync(join(app, 'ui', 'tsconfig.tsbuildinfo')), false);
  assert.equal(existsSync(join(app, 'ui', 'src', 'module_bindings')), true);
  assert.equal(readFileSync(join(app, 'BUG_REPORT.md'), 'utf8'), 'latest harness report\n');
  assert.equal(readFileSync(join(app, 'bug-report-quality.json'), 'utf8'), '{}\n');
  assert.equal(readFileSync(join(app, 'server.log'), 'utf8'), 'new server output\n');
  assert.equal(readFileSync(join(app, '.server.pid'), 'utf8'), '200\n');
  assert.equal(readFileSync(join(app, 'ui', 'vite.log'), 'utf8'), 'new client output\n');
  assert.equal(statSync(client).ino, watchedDirectoryIdentity, 'restore replaced a watched source directory');
});

test('source seeding copies arbitrary layouts without dependencies or repair evidence', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-source-seed-'));
  const source = join(root, 'source');
  const target = join(root, 'target');
  put(join(source, 'unconventional', 'api', 'main.go'), 'package main\n');
  put(join(source, 'unconventional', 'node_modules', 'dep.js'), 'dependency\n');
  put(join(source, '.prompt-build-l1.md'), 'model-authored file\n');

  seedAppSource(source, target);

  assert.equal(readFileSync(join(target, 'unconventional', 'api', 'main.go'), 'utf8'), 'package main\n');
  assert.equal(existsSync(join(target, 'unconventional', 'node_modules')), false);
  assert.equal(readFileSync(join(target, '.prompt-build-l1.md'), 'utf8'), 'model-authored file\n');
  if (process.platform !== 'win32') {
    assert.equal(statSync(join(target, 'unconventional')).mode & 0o702, 0o700);
    assert.equal(statSync(join(target, 'unconventional', 'api', 'main.go')).mode & 0o602, 0o600);
  }
});

test('source operations reject overlapping trees before deleting data', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-source-overlap-'));
  const app = join(root, 'app');
  try {
    put(join(app, 'src', 'app.ts'), 'preserve me\n');
    assert.throws(() => snapshotAppSource(app, app), /must not overlap/);
    assert.throws(() => snapshotAppSource(app, join(app, 'snapshot')), /must not overlap/);
    assert.throws(() => resetAppToSource(join(app, 'src'), app), /must not overlap/);
    assert.equal(readFileSync(join(app, 'src', 'app.ts'), 'utf8'), 'preserve me\n');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('source copies reject symbolic links before changing permissions', { skip: process.platform === 'win32' }, () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-source-link-'));
  const source = join(root, 'source');
  const outside = join(root, 'outside.txt');
  try {
    put(outside, 'outside\n');
    mkdirSync(source, { recursive: true });
    symlinkSync(outside, join(source, 'link.txt'));
    assert.throws(() => seedAppSource(source, join(root, 'target')),
      /unsupported filesystem entry link\.txt/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('source copies leave out links that the app ignores', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-source-ignored-link-'));
  const app = join(root, 'app');
  const snapshot = join(root, 'snapshot');
  const release = join(app, '.runtime', 'release');
  try {
    put(join(app, '.gitignore'), '.runtime/\n');
    put(join(app, 'src', 'app.ts'), 'export const app = true;\n');
    put(join(release, 'index.html'), 'built\n');
    symlinkSync(release, join(app, '.runtime', 'previous'), 'junction');

    snapshotAppSource(app, snapshot);
    assert.equal(existsSync(join(snapshot, '.runtime', 'previous')), false);
    assert.equal(hashAppSource(snapshot).sha256, hashAppSource(app).sha256);
    restoreAppSource(snapshot, app);
    assert.equal(readFileSync(join(release, 'index.html'), 'utf8'), 'built\n');

    symlinkSync(release, join(app, 'src', 'linked'), 'junction');
    assert.throws(() => snapshotAppSource(app, snapshot), /unsupported filesystem entry src.linked/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('source snapshots ignore nested node_modules symlinks', { skip: process.platform === 'win32' }, () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-source-dependency-link-'));
  const app = join(root, 'app');
  const snapshot = join(root, 'snapshot');
  const dependencies = join(root, 'dependencies');
  const dependencyLink = join(app, '_scratch', 'rls-client', 'node_modules');
  try {
    put(join(app, 'src', 'app.ts'), 'export const app = true;\n');
    put(join(dependencies, 'package', 'index.js'), 'dependency\n');
    mkdirSync(join(app, '_scratch', 'rls-client'), { recursive: true });
    symlinkSync(dependencies, dependencyLink, 'dir');

    const identity = hashAppSource(app);
    assert.doesNotThrow(() => assertPlainAppSourceTree(app));
    snapshotAppSource(app, snapshot);
    assert.equal(existsSync(join(snapshot, '_scratch', 'rls-client', 'node_modules')), false);
    restoreAppSource(snapshot, app);
    assert.equal(existsSync(dependencyLink), true);
    put(join(dependencies, 'package', 'index.js'), 'changed dependency\n');
    assert.equal(hashAppSource(app).sha256, identity.sha256);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('source restore replaces symbolic links without touching their targets',
  { skip: process.platform === 'win32' }, () => {
    const root = mkdtempSync(join(tmpdir(), 'stack-bench-restore-link-'));
    const snapshot = join(root, 'snapshot');
    const app = join(root, 'app');
    const outside = join(root, 'outside.txt');
    try {
      put(join(snapshot, 'src', 'app.ts'), 'restored\n');
      put(outside, 'outside\n');
      mkdirSync(join(app, 'src'), { recursive: true });
      symlinkSync(outside, join(app, 'src', 'app.ts'));
      restoreAppSource(snapshot, app);
      assert.equal(readFileSync(join(app, 'src', 'app.ts'), 'utf8'), 'restored\n');
      assert.equal(readFileSync(outside, 'utf8'), 'outside\n');
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

test('clean source reset removes all runtime state and preserves only root git metadata', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-clean-source-reset-'));
  const app = join(root, 'app');
  const snapshot = join(root, 'snapshot');
  try {
    put(join(app, 'src', 'app.ts'), 'export const value = 1;\n');
    put(join(app, 'src', 'stack-bench', 'runtime.ts'), 'export const owned = true;\n');
    put(join(app, 'src', 'server.txt'), 'model-authored input\n');
    put(join(app, '.git', 'HEAD'), 'before-reset\n');
    snapshotAppSource(app, snapshot);

    put(join(app, 'src', 'app.ts'), 'export const value = 2;\n');
    put(join(app, 'introduced.ts'), 'remove me\n');
    put(join(app, '.git', 'HEAD'), 'preserved\n');
    put(join(app, 'node_modules', 'package', 'index.js'), 'patched dependency\n');
    put(join(app, 'server', 'node_modules', 'package', 'index.js'), 'nested dependency\n');
    put(join(app, 'dist', 'server.js'), 'generated\n');
    put(join(app, 'client', '.vite', 'bundle.js'), 'generated\n');
    put(join(app, 'client', '.cache', 'entry'), 'cached\n');
    put(join(app, 'client', 'src', 'module_bindings', 'index.ts'), 'generated binding\n');
    put(join(app, 'server', 'tsconfig.tsbuildinfo'), 'compiler cache\n');
    put(join(app, 'stack-bench', 'bundle.json'), '{"private":true}\n');
    put(join(app, 'BUG_REPORT.md'), 'repair evidence\n');
    put(join(app, 'server.log'), 'runtime log\n');
    put(join(app, 'client.log'), 'runtime log\n');
    put(join(app, 'vite.log'), 'runtime log\n');
    put(join(app, '.server.pid'), '200\n');

    resetAppToSource(snapshot, app);

    assert.equal(readFileSync(join(app, 'src', 'app.ts'), 'utf8'), 'export const value = 1;\n');
    assert.equal(readFileSync(join(app, 'src', 'stack-bench', 'runtime.ts'), 'utf8'),
      'export const owned = true;\n');
    assert.equal(readFileSync(join(app, 'src', 'server.txt'), 'utf8'), 'model-authored input\n');
    assert.equal(readFileSync(join(app, '.git', 'HEAD'), 'utf8'), 'preserved\n');
    for (const path of ['introduced.ts', 'node_modules', join('server', 'node_modules'),
      'dist', join('client', '.vite'), join('client', '.cache'),
      join('client', 'src', 'module_bindings'), join('server', 'tsconfig.tsbuildinfo'),
      'stack-bench', 'BUG_REPORT.md', 'server.log', 'client.log', 'vite.log', '.server.pid']) {
      assert.equal(existsSync(join(app, path)), false, `${path} survived the clean source reset`);
    }
    if (process.platform !== 'win32') {
      chmodSync(join(snapshot, 'src'), 0o555);
      chmodSync(join(snapshot, 'src', 'app.ts'), 0o444);
      resetAppToSource(snapshot, app);
      assert.equal(statSync(join(app, 'src')).mode & 0o702, 0o700);
      assert.equal(statSync(join(app, 'src', 'app.ts')).mode & 0o602, 0o600);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('source identity leaves out what the app\'s own ignore files exclude, and older records keep their rule', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-ignored-identity-'));
  const app = join(root, 'app');
  const plain = join(root, 'plain');
  const before = process.env[SOURCE_IDENTITY_RULE_VARIABLE];
  try {
    put(join(app, '.gitignore'), '.runtime/\n.env.local\n');
    put(join(app, 'server.mjs'), 'export const port = 1;\n');
    put(join(app, '.env.local'), 'STDB_URI=one\n');
    put(join(app, '.runtime', 'server.state'), '100 stamp\n');
    put(join(app, '.runtime', 'keys', 'service-key'), 'secret\n');
    const current = hashAppSource(app);
    assert.deepEqual([...current.files].sort(), ['.gitignore', 'server.mjs']);
    // A level's saved copy keeps the ignored files and must hash like the live app it came from.
    snapshotAppSource(app, join(root, 'saved'));
    assert.equal(existsSync(join(root, 'saved', '.runtime', 'server.state')), true);
    assert.equal(hashAppSource(join(root, 'saved')).sha256, current.sha256);
    assert.equal(matchRecordedSourceIdentity(join(root, 'saved'), { sha256: hashAppSource(app, 'all-files').sha256 }).sha256,
      hashAppSource(app, 'all-files').sha256);
    put(join(app, '.runtime', 'server.state'), '200 stamp\n');
    put(join(app, '.env.local'), 'STDB_URI=two\n');
    assert.equal(hashAppSource(app).sha256, current.sha256);
    // A start may lock its runtime folder away from the controller.
    if (process.platform !== 'win32') {
      chmodSync(join(app, '.runtime'), 0o000);
      try {
        assert.equal(hashAppSource(app).sha256, current.sha256);
        assert.doesNotThrow(() => assertPlainAppSourceTree(app));
      } finally { chmodSync(join(app, '.runtime'), 0o755); }
    }
    const allFiles = hashAppSource(app, 'all-files');
    assert.equal(allFiles.files.length, 5);
    delete process.env[SOURCE_IDENTITY_RULE_VARIABLE];
    assert.deepEqual(adoptRecordedSourceIdentity(app, { sha256: allFiles.sha256, files: allFiles.files.length }), allFiles);
    assert.equal(process.env[SOURCE_IDENTITY_RULE_VARIABLE], 'all-files');
    assert.equal(hashAppSource(app).sha256, allFiles.sha256);
    assert.equal(adoptRecordedSourceIdentity(app, { sha256: current.sha256 }).sha256, current.sha256);
    assert.equal(process.env[SOURCE_IDENTITY_RULE_VARIABLE], 'app-ignore');
    put(join(app, 'server.mjs'), 'export const port = 2;\n');
    assert.notEqual(hashAppSource(app).sha256, current.sha256);
    // Without ignore files both rules agree, so earlier records still match.
    put(join(plain, 'server.mjs'), 'export const port = 1;\n');
    assert.equal(hashAppSource(plain, 'app-ignore').sha256, hashAppSource(plain, 'all-files').sha256);
  } finally {
    if (before === undefined) delete process.env[SOURCE_IDENTITY_RULE_VARIABLE];
    else process.env[SOURCE_IDENTITY_RULE_VARIABLE] = before;
    rmSync(root, { recursive: true, force: true });
  }
});

test('source identity matches preserved bytes and ignores dependencies and harness evidence', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-source-identity-'));
  const app = join(root, 'app');
  const snapshot = join(root, 'snapshot');
  try {
    put(join(app, 'src', 'app.ts'), 'export const value = 1;\n');
    put(join(app, 'node_modules', 'dep', 'index.js'), 'dependency v1\n');
    put(join(app, 'stack-bench', 'bundle.json'), '{}\n');
    put(join(app, 'client', 'src', 'module_bindings', 'index.ts'), 'generated v1\n');
    put(join(app, 'BUG_REPORT.md'), 'private evidence\n');
    put(join(app, 'bug-report-quality.json'), '{}\n');
    put(join(app, 'server.log'), 'server output v1\n');
    put(join(app, '.server.pid'), '100\n');
    put(join(app, 'client', 'vite.log'), 'client output v1\n');
    put(join(app, 'src', 'stack-bench', 'runtime.ts'), 'export const owned = 1;\n');
    put(join(app, 'src', 'server.txt'), 'model-authored input v1\n');
    put(join(app, '.npm-cache', 'tool-artifact'), 'cache v1\n');
    const first = hashAppSource(app);
    assert.deepEqual(assertAppSourceIdentity(app, first.sha256), first);
    snapshotAppSource(app, snapshot);
    assert.equal(hashAppSource(snapshot).sha256, first.sha256);
    put(join(app, 'node_modules', 'dep', 'index.js'), 'dependency v2\n');
    put(join(app, 'stack-bench', 'bundle.json'), '{"changed":true}\n');
    put(join(app, 'client', 'src', 'module_bindings', 'index.ts'), 'generated v2\n');
    put(join(app, 'server.log'), 'server output v2\n');
    put(join(app, '.server.pid'), '200\n');
    put(join(app, 'client', 'vite.log'), 'client output v2\n');
    put(join(app, '.npm-cache', 'tool-artifact'), 'cache v2\n');
    // Log and pid files an application writes at startup, at any depth.
    put(join(app, 'app.log'), 'listening\n');
    put(join(app, '.app.pid'), '4242\n');
    put(join(app, '.run', 'frontend.log'), 'ready\n');
    assert.equal(hashAppSource(app).sha256, first.sha256);
    // The .run directory is runtime state; other files an app writes still count as source.
    put(join(app, '.run', 'frontend-build'), 'marker\n');
    assert.equal(hashAppSource(app).sha256, first.sha256);
    put(join(app, 'state', 'frontend.json'), '{}\n');
    assert.notEqual(hashAppSource(app).sha256, first.sha256);
    rmSync(join(app, 'state'), { recursive: true });
    put(join(app, 'src', 'stack-bench', 'runtime.ts'), 'export const owned = 2;\n');
    assert.notEqual(hashAppSource(app).sha256, first.sha256);
    put(join(app, 'src', 'stack-bench', 'runtime.ts'), 'export const owned = 1;\n');
    put(join(app, 'src', 'server.txt'), 'model-authored input v2\n');
    assert.notEqual(hashAppSource(app).sha256, first.sha256);
    put(join(app, 'src', 'server.txt'), 'model-authored input v1\n');
    put(join(app, 'src', 'app.ts'), 'export const value = 2;\n');
    assert.notEqual(hashAppSource(app).sha256, first.sha256);
    assert.throws(() => assertAppSourceIdentity(app, first.sha256, 'restored mutation source'),
      /restored mutation source hash .* does not match/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
