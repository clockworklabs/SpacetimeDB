#!/usr/bin/env node

import { createHash } from 'node:crypto';
import { existsSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import { SOURCE_IDENTITY_SCHEME } from '../src/releases/release-source.js';
import { STACK_BENCH_RUNNER_PLATFORM } from '../src/runtime/runner-environment.js';

export const RUST_BUILDER_IMAGE =
  'rust:1.93-slim-bookworm@sha256:8f8609d448e821fbc0e44241bc5ca4ce49663cc6306ff1a17f655a0e2a7cd084';
export const BINARY_NAMES = Object.freeze(['spacetimedb-cli', 'spacetimedb-standalone']);
const PROVENANCE_NAME = 'spacetimedb-binaries.json';

interface BinarySourceIdentity {
  identityScheme: typeof SOURCE_IDENTITY_SCHEME;
  revision: string;
  sha256: string;
  files: number;
}

interface BinaryRecord {
  sha256: string;
  size: number;
}

// Published images take Spacetime from a release; a local image may compile this checkout.
type SpacetimeOrigin =
  | { kind: 'release'; version: string }
  | { kind: 'checkout'; builderImage: string; source: BinarySourceIdentity };

interface BinaryProvenance {
  schemaVersion: 3;
  platform: typeof STACK_BENCH_RUNNER_PLATFORM;
  origin: SpacetimeOrigin;
  binaries: Record<string, BinaryRecord>;
}

function sha256File(path: string): string {
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}

function binaryPath(stackBenchRoot: string, name: string): string {
  return join(stackBenchRoot, 'container', 'bin', name);
}

function provenancePath(stackBenchRoot: string): string {
  return join(stackBenchRoot, 'container', PROVENANCE_NAME);
}

function assertSha256(value: unknown, label: string): asserts value is string {
  if (typeof value !== 'string' || !/^[a-f0-9]{64}$/.test(value)) {
    throw new Error(`${label} must be a SHA-256 digest`);
  }
}

function inspectBinary(path: string, name: string): BinaryRecord {
  if (!existsSync(path)) {
    throw new Error(`${name} is absent; run pnpm run build:linux-cli`);
  }
  const stat = statSync(path);
  if (!stat.isFile() || stat.size < 4) throw new Error(`${name} is not a non-empty file`);
  const magic = readFileSync(path).subarray(0, 4);
  if (!magic.equals(Buffer.from([0x7f, 0x45, 0x4c, 0x46]))) {
    throw new Error(`${name} is not a Linux ELF binary`);
  }
  return { sha256: sha256File(path), size: stat.size };
}

function assertOrigin(origin: SpacetimeOrigin): void {
  if (origin?.kind === 'release') {
    if (!/^\d+\.\d+\.\d+$/.test(origin.version ?? '')) {
      throw new Error('Spacetime release version must be x.y.z');
    }
    return;
  }
  if (origin?.kind !== 'checkout') throw new Error('Spacetime origin must be a release or a checkout');
  if (origin.builderImage !== RUST_BUILDER_IMAGE) {
    throw new Error('checkout binaries must use the pinned Rust builder image');
  }
  const source = origin.source;
  if (source?.identityScheme !== SOURCE_IDENTITY_SCHEME) {
    throw new Error('binary source identity scheme is unsupported');
  }
  assertSha256(source?.sha256, 'binary source identity');
  if (!/^[a-f0-9]{40}(?:[a-f0-9]{24})?$/.test(source?.revision ?? '')) {
    throw new Error('binary source revision must be an exact commit id');
  }
  if (!Number.isSafeInteger(source?.files) || source.files < 1) {
    throw new Error('binary source file count must be a positive integer');
  }
}

export function releaseOrigin(version: string): SpacetimeOrigin {
  return { kind: 'release', version };
}

export function checkoutOrigin(source: BinarySourceIdentity): SpacetimeOrigin {
  return { kind: 'checkout', builderImage: RUST_BUILDER_IMAGE,
    source: { identityScheme: source?.identityScheme,
      revision: source?.revision, sha256: source?.sha256, files: source?.files } };
}

export function createBinaryProvenance(stackBenchRoot: string,
  origin: SpacetimeOrigin): BinaryProvenance {
  assertOrigin(origin);
  const binaries: Record<string, BinaryRecord> = {};
  for (const name of BINARY_NAMES) binaries[name] = inspectBinary(binaryPath(stackBenchRoot, name), name);
  return { schemaVersion: 3, platform: STACK_BENCH_RUNNER_PLATFORM, origin, binaries };
}

export function assertBinarySourceUnchanged(before: BinarySourceIdentity,
  after: BinarySourceIdentity): void {
  if (before?.identityScheme !== after?.identityScheme
    || before?.revision !== after?.revision || before?.sha256 !== after?.sha256
    || before?.files !== after?.files) {
    throw new Error('binary source changed during the build');
  }
}

function readProvenance(stackBenchRoot: string): BinaryProvenance {
  const path = provenancePath(stackBenchRoot);
  if (!existsSync(path)) {
    throw new Error(`${PROVENANCE_NAME} is absent; run pnpm run build:linux-cli`);
  }
  let manifest: BinaryProvenance & { status?: string };
  try { manifest = JSON.parse(readFileSync(path, 'utf8')); }
  catch (error) {
    throw new Error(`${PROVENANCE_NAME} is not valid JSON: ${error instanceof Error
      ? error.message : String(error)}`);
  }
  if (manifest.status === 'unbuilt') {
    throw new Error(`${PROVENANCE_NAME} has no verified binaries; run pnpm run build:linux-cli`);
  }
  return manifest;
}

export function verifyBinaryProvenance(stackBenchRoot: string): BinaryProvenance {
  const manifest = readProvenance(stackBenchRoot);
  if (manifest.schemaVersion !== 3) throw new Error('unsupported binary provenance schema');
  if (manifest.platform !== STACK_BENCH_RUNNER_PLATFORM) {
    throw new Error(`binary provenance platform must be ${STACK_BENCH_RUNNER_PLATFORM}`);
  }
  assertOrigin(manifest.origin);
  for (const name of BINARY_NAMES) {
    const expected = manifest.binaries?.[name];
    assertSha256(expected?.sha256, `${name} recorded checksum`);
    if (!Number.isSafeInteger(expected.size) || expected.size < 4) {
      throw new Error(`${name} recorded size is invalid`);
    }
    const actual = inspectBinary(binaryPath(stackBenchRoot, name), name);
    if (actual.size !== expected.size) throw new Error(`${name} size does not match provenance`);
    if (actual.sha256 !== expected.sha256) throw new Error(`${name} checksum does not match provenance`);
  }
  return manifest;
}

function option(args: string[], name: string): string {
  const index = args.indexOf(name);
  const value = index === -1 ? undefined : args[index + 1];
  if (!value) throw new Error(`${name} is required`);
  return value;
}

function main(): void {
  const [command, ...args] = process.argv.slice(2);
  if (command === 'record-release' || command === 'record-checkout') {
    // The checkout stage records the identity of the immutable Git archive it compiles.
    // Neither path needs a host-built binary or Git metadata.
    const root = resolve(option(args, '--root'));
    const origin = command === 'record-release' ? releaseOrigin(option(args, '--version'))
      : checkoutOrigin(JSON.parse(readFileSync(resolve(option(args, '--source-file')), 'utf8')));
    writeFileSync(provenancePath(root), `${JSON.stringify(createBinaryProvenance(root, origin), null, 2)}\n`);
    return;
  }
  if (command === 'verify') {
    verifyBinaryProvenance(resolve(option(args, '--root')));
    console.log('verified SpacetimeDB CLI and standalone binary provenance');
    return;
  }
  throw new Error('Usage: binary-provenance record-release --root PATH --version X.Y.Z | record-checkout --root PATH --source-file PATH | verify --root PATH');
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  try { main(); }
  catch (error) {
    console.error(`binary provenance failed: ${error instanceof Error ? error.message : String(error)}`);
    process.exit(1);
  }
}
