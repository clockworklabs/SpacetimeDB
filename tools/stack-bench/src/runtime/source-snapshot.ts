import { spawnSync } from 'node:child_process';
import { accessSync, chmodSync, constants, cpSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync,
  readdirSync, rmSync } from 'node:fs';
import type { Dirent } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, isAbsolute, join, posix, relative, resolve, sep } from 'node:path';

import { hashDirectory } from '../evidence/provenance.js';
import { CODING_CONTAINER_BUG_REPORT_FILE } from './coding-container-policy.js';
import type { HashFilesResult } from '../evidence/provenance.js';

// Snapshots contain model-authored source, not runtime state or repair evidence.
const PRESERVED_DIRS = new Set(['node_modules']);
const ROOT_PRESERVED_DIRS = new Set(['.git', 'stack-bench']);
const TRANSIENT_DIRS = new Set([
  'dist', '.vite', 'coverage',
  '.apt', '.cache', '.debroot', '.libs', '.npm-cache', '.pw-browsers', '.pwcache', '.run',
]);
const TRANSIENT_PATHS = new Set(['client/src/module_bindings']);
const ROOT_RUNTIME_FILES = new Set([
  CODING_CONTAINER_BUG_REPORT_FILE, 'client.log', 'server.log', 'vite.log',
]);

type DirectoryDisposition = 'preserve' | 'transient' | 'source';

function assertSeparateTrees(from: string, to: string): void {
  const source = resolve(from);
  const target = resolve(to);
  const overlaps = (root: string, candidate: string): boolean => {
    const rel = relative(root, candidate);
    return rel === '' || (!rel.startsWith(`..${sep}`) && rel !== '..' && !isAbsolute(rel));
  };
  if (overlaps(source, target) || overlaps(target, source)) {
    throw new Error(`source and destination trees must not overlap: ${source} and ${target}`);
  }
}

function preservedRuntimeFile(rel: string): boolean {
  const normalized = rel.replaceAll('\\', '/');
  // Log and pid files are runtime output wherever an application writes them,
  // like the named ones above; nothing else is excluded by name.
  return ROOT_RUNTIME_FILES.has(normalized) || normalized.endsWith('.pid')
    || normalized.endsWith('.log');
}

function transientRuntimeFile(path: string, rel: string): boolean {
  if (basename(rel).endsWith('.tsbuildinfo')) return true;
  if (rel.replaceAll('\\', '/') !== '.env.local') return false;
  const stat = lstatSync(path);
  if (!stat.isFile() || stat.size > 64 * 1024) return false;
  // Convex writes leased URLs here; an extra authored key keeps the file in source.
  const lines = readFileSync(path, 'utf8').split(/\r?\n/).map(line => line.trim())
    .filter(line => line && !line.startsWith('#'));
  return lines.length > 0 && lines.every(line => /^(?:VITE_CONVEX_URL|VITE_CONVEX_SITE_URL)\s*=/.test(line));
}

function directoryDisposition(rel: string): DirectoryDisposition {
  const normalized = rel.replaceAll('\\', '/');
  if (TRANSIENT_PATHS.has(normalized)) return 'transient';
  const name = basename(rel);
  if (ROOT_PRESERVED_DIRS.has(normalized)) return 'preserve';
  if (PRESERVED_DIRS.has(name)) return 'preserve';
  if (TRANSIENT_DIRS.has(name)) return 'transient';
  return 'source';
}

function ensureWritable(path: string): void {
  const stat = lstatSync(path);
  const ownerAccess = stat.isDirectory() ? 0o700 : 0o600;
  // Fresh copies belong to the controller. Agent-owned files already give its
  // group access; a capability-dropped controller cannot chmod those files.
  if (process.platform === 'win32' || stat.uid === process.getuid?.()) {
    if ((stat.mode & ownerAccess) !== ownerAccess) chmodSync(path, stat.mode | ownerAccess);
  } else accessSync(path, constants.W_OK | (stat.isDirectory() ? constants.X_OK : 0));
}

function copySourceTree(from: string, to: string, rel = '', writable = false, root = from): void {
  if (!existsSync(from)) return;
  mkdirSync(to, { recursive: true });
  if (writable) ensureWritable(to);
  for (const entry of readdirSync(from, { withFileTypes: true })) {
    const childRel = rel ? join(rel, entry.name) : entry.name;
    if (directoryDisposition(childRel) !== 'source') continue;
    const source = join(from, entry.name);
    const target = join(to, entry.name);
    if (!entry.isDirectory() && (preservedRuntimeFile(childRel) || transientRuntimeFile(source, childRel))) continue;
    if (entry.isDirectory()) copySourceTree(source, target, childRel, writable, root);
    else if (entry.isFile()) {
      cpSync(source, target, { force: true, dereference: false });
      // Docker's workspace handoff assigns the unprivileged agent afterwards.
      if (writable) ensureWritable(target);
    } else if (!appIgnoredFiles(root, [childRel.replaceAll('\\', '/')]).size) {
      throw new Error(`application source contains unsupported filesystem entry ${childRel}`);
    }
  }
}

// Source-only restores can keep dependencies for a live coding workspace.
// Stopped-runtime materialization must remove them before accepted startup.
function removeAbsent(path: string, rel: string, cleanDependencies: boolean): void {
  if (cleanDependencies && basename(rel) === 'node_modules') {
    rmSync(path, { recursive: true, force: true });
    return;
  }
  const disposition = directoryDisposition(rel);
  if (disposition === 'preserve') return;
  if (disposition === 'transient') {
    rmSync(path, { recursive: true, force: true });
    return;
  }
  const stat = lstatSync(path);
  if (!stat.isDirectory()) {
    if (!preservedRuntimeFile(rel)) rmSync(path, { force: true });
    return;
  }
  for (const entry of readdirSync(path, { withFileTypes: true })) {
    removeAbsent(join(path, entry.name), join(rel, entry.name), cleanDependencies);
  }
  if (readdirSync(path).length === 0) rmSync(path, { recursive: true, force: true });
}

function syncSourceTree(snapshot: string, appDir: string, cleanDependencies: boolean, rel = ''): void {
  mkdirSync(appDir, { recursive: true });
  ensureWritable(appDir);
  const snapshotNames = new Set(readdirSync(snapshot));

  for (const entry of readdirSync(appDir, { withFileTypes: true })) {
    const childRel = rel ? join(rel, entry.name) : entry.name;
    if (!entry.isDirectory() && transientRuntimeFile(join(appDir, entry.name), childRel)) {
      rmSync(join(appDir, entry.name), { force: true });
      continue;
    }
    if (cleanDependencies && entry.name === 'node_modules') {
      rmSync(join(appDir, entry.name), { recursive: true, force: true });
      continue;
    }
    const disposition = directoryDisposition(childRel);
    if (disposition === 'preserve') continue;
    if (!entry.isDirectory() && preservedRuntimeFile(childRel)) continue;
    if (disposition === 'transient') {
      rmSync(join(appDir, entry.name), { recursive: true, force: true });
      continue;
    }
    if (!snapshotNames.has(entry.name)) removeAbsent(join(appDir, entry.name), childRel, cleanDependencies);
  }

  for (const entry of readdirSync(snapshot, { withFileTypes: true })) {
    if (cleanDependencies && entry.name === 'node_modules') continue;
    const childRel = rel ? join(rel, entry.name) : entry.name;
    const source = join(snapshot, entry.name);
    const target = join(appDir, entry.name);
    if (!entry.isDirectory() && transientRuntimeFile(source, childRel)) continue;
    if (entry.isDirectory()) {
      if (existsSync(target) && !lstatSync(target).isDirectory()) rmSync(target, { force: true });
      syncSourceTree(source, target, cleanDependencies, childRel);
      continue;
    }
    if (!entry.isFile()) {
      throw new Error(`source snapshot contains unsupported filesystem entry ${childRel}`);
    }
    if (existsSync(target) && !lstatSync(target).isFile()) {
      if (lstatSync(target).isDirectory()) {
        removeAbsent(target, childRel, cleanDependencies);
        if (existsSync(target)) {
          throw new Error(`cannot restore source file over preserved directory: ${childRel}`);
        }
      } else rmSync(target, { force: true });
    }
    cpSync(source, target, { force: true, dereference: false });
    ensureWritable(target);
  }
}

export function snapshotAppSource(appDir: string, to: string): void {
  assertSeparateTrees(appDir, to);
  rmSync(to, { recursive: true, force: true });
  copySourceTree(appDir, to);
}

// Git reads only the app's ignore files. Its repository is an empty one of ours, with no user or
// system configuration, so nothing the agent configured in its own repository runs.
function withAppIgnoreCheck<T>(root: string, run: (check: (paths: readonly string[]) => Set<string>) => T): T {
  const gitDir = mkdtempSync(join(tmpdir(), 'stack-bench-ignored-'));
  try {
    const env: NodeJS.ProcessEnv = { ...Object.fromEntries(Object.entries(process.env)
      .filter(([key]) => !key.startsWith('GIT_'))),
    GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(gitDir, 'no-global-config'), HOME: gitDir,
    XDG_CONFIG_HOME: gitDir };
    const git = (args: string[], input?: string) => spawnSync('git', args,
      { env, encoding: 'utf8', input, maxBuffer: 64 * 1024 * 1024, timeout: 60_000 });
    const init = git(['init', '-q', '--bare', gitDir]);
    if (init.status !== 0) throw new Error(`git init failed: ${init.stderr || init.error?.message}`);
    return run(paths => {
      if (!paths.length) return new Set();
      // Exit 1 means nothing is ignored.
      const checked = git(['--git-dir', gitDir, '--work-tree', root, 'check-ignore', '--no-index', '--stdin', '-z'],
        `${paths.join('\0')}\0`);
      if (checked.status !== 0 && checked.status !== 1) {
        throw new Error(`git check-ignore failed: ${checked.stderr || checked.error?.message}`);
      }
      return new Set(checked.stdout.split('\0').filter(Boolean));
    });
  } finally { rmSync(gitDir, { recursive: true, force: true }); }
}

export function appIgnoredFiles(root: string, files: readonly string[]): Set<string> {
  return files.length ? withAppIgnoreCheck(root, check => check(files)) : new Set();
}

// Answers one directory at a time, so an ignored folder is excluded before anything reads it.
function appIgnoreMatcher(root: string, check: (paths: readonly string[]) => Set<string>) {
  const byDirectory = new Map<string, Set<string>>();
  return (rel: string): boolean => {
    const path = rel.replaceAll('\\', '/');
    const parent = posix.dirname(path) === '.' ? '' : posix.dirname(path);
    let ignored = byDirectory.get(parent);
    if (!ignored) {
      // No trailing slash: git reads the entry's type from disk, and `dir/` would match `dir/*`.
      ignored = check(readdirSync(join(root, parent)).map(name => parent ? `${parent}/${name}` : name));
      byDirectory.set(parent, ignored);
    }
    return ignored.has(path);
  };
}

// A store's own ignore files mark its runtime state, which its start may rewrite or lock away, so
// the source identity leaves it out. Runs recorded before that rule hashed every file; a regrade
// of one adopts `all-files` from its record, and the environment carries it to child processes.
export type SourceIdentityRule = 'app-ignore' | 'all-files';
export const SOURCE_IDENTITY_RULE_VARIABLE = 'STACK_BENCH_SOURCE_IDENTITY';

export function sourceIdentityRule(env: NodeJS.ProcessEnv = process.env): SourceIdentityRule {
  const value = env[SOURCE_IDENTITY_RULE_VARIABLE] ?? 'app-ignore';
  if (value !== 'app-ignore' && value !== 'all-files') {
    throw new Error(`${SOURCE_IDENTITY_RULE_VARIABLE} must be app-ignore or all-files`);
  }
  return value;
}

export function hashAppSource(appDir: string, rule: SourceIdentityRule = sourceIdentityRule()): HashFilesResult {
  const hash = (ignored: (rel: string, entry: Dirent) => boolean) => hashDirectory(appDir, {
    exclude: (rel, entry) => directoryDisposition(rel) !== 'source'
      || (!entry.isDirectory() && (preservedRuntimeFile(rel) || transientRuntimeFile(join(appDir, rel), rel)))
      || ignored(rel, entry) });
  return rule === 'all-files' ? hash(() => false)
    : withAppIgnoreCheck(appDir, check => hash(appIgnoreMatcher(appDir, check)));
}

function recordedSourceRule(appDir: string, recorded: { sha256: string; files?: number }) {
  for (const rule of ['app-ignore', 'all-files'] as const) {
    const source = hashAppSource(appDir, rule);
    if (source.sha256 === recorded.sha256 && (recorded.files === undefined || source.files.length === recorded.files)) {
      return { rule, source };
    }
  }
  return null;
}

// A saved source's hash under the rule that reproduces its record, or the current rule if none does.
export function matchRecordedSourceIdentity(appDir: string,
  recorded: { sha256: string; files?: number }): HashFilesResult {
  return recordedSourceRule(appDir, recorded)?.source ?? hashAppSource(appDir);
}

// The same, and the rest of this process continues the saved work under that rule.
export function adoptRecordedSourceIdentity(appDir: string,
  recorded: { sha256: string; files?: number }): HashFilesResult {
  const match = recordedSourceRule(appDir, recorded);
  if (!match) return hashAppSource(appDir);
  process.env[SOURCE_IDENTITY_RULE_VARIABLE] = match.rule;
  return match.source;
}

export function assertAppSourceIdentity(appDir: string, expectedSha256: string,
  context = 'application source'): HashFilesResult {
  const actual = hashAppSource(appDir);
  if (actual.sha256 !== expectedSha256) {
    throw new Error(`${context} hash ${actual.sha256} does not match ${expectedSha256}`);
  }
  return actual;
}

// Validate only the files that belong to the source identity. Dependency,
// build-output, and harness directories can contain links created by their
// own tools and are excluded from the source snapshot and hash.
export function assertPlainAppSourceTree(appDir: string): void {
  if (!existsSync(appDir)) return;
  if (!lstatSync(appDir).isDirectory()) throw new Error('application source root is not a plain directory');
  const check = (ignored: (rel: string, entry: Dirent) => boolean): void => {
    const walk = (directory: string, rel = ''): void => {
      for (const entry of readdirSync(directory, { withFileTypes: true })) {
        const childRel = rel ? join(rel, entry.name) : entry.name;
        if (directoryDisposition(childRel) !== 'source') continue;
        if (!entry.isDirectory() && (preservedRuntimeFile(childRel)
          || transientRuntimeFile(join(directory, entry.name), childRel))) continue;
        if (ignored(childRel, entry)) continue;
        if (entry.isDirectory()) walk(join(directory, entry.name), childRel);
        else if (!entry.isFile()) {
          throw new Error(`application source contains unsupported filesystem entry ${childRel}`);
        }
      }
    };
    walk(appDir);
  };
  if (sourceIdentityRule() === 'all-files') check(() => false);
  else withAppIgnoreCheck(appDir, ignoreCheck => check(appIgnoreMatcher(appDir, ignoreCheck)));
}

export function restoreAppSource(from: string, appDir: string,
  { cleanDependencies = false }: { cleanDependencies?: boolean } = {}): void {
  if (!existsSync(from)) throw new Error(`source snapshot does not exist: ${from}`);
  assertSeparateTrees(from, appDir);
  syncSourceTree(from, appDir, cleanDependencies);
}

export function resetAppToSource(from: string, appDir: string): void {
  if (!existsSync(from)) throw new Error(`source snapshot does not exist: ${from}`);
  assertSeparateTrees(from, appDir);
  mkdirSync(appDir, { recursive: true });
  for (const entry of readdirSync(appDir, { withFileTypes: true })) {
    if (entry.name === '.git') continue;
    rmSync(join(appDir, entry.name), { recursive: entry.isDirectory(), force: true });
  }
  copySourceTree(from, appDir, '', true);
}

export function seedAppSource(from: string, appDir: string): void {
  if (!existsSync(from)) throw new Error(`source seed does not exist: ${from}`);
  assertSeparateTrees(from, appDir);
  copySourceTree(from, appDir, '', true);
}
