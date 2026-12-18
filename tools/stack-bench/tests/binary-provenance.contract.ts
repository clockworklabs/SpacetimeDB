import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';

import { assertBinarySourceUnchanged, checkoutOrigin, createBinaryProvenance, releaseOrigin,
  RUST_BUILDER_IMAGE, verifyBinaryProvenance } from '../container/binary-provenance.js';
import { STACK_BENCH_ROOT } from '../src/package-root.js';
import { binarySourceIdentity, SOURCE_IDENTITY_SCHEME }
  from '../src/releases/release-source.js';

const SOURCE = { identityScheme: SOURCE_IDENTITY_SCHEME,
  revision: 'a'.repeat(40), sha256: 'b'.repeat(64), files: 12 } as const;

function fixture(): string {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-binaries-'));
  const bin = join(root, 'container', 'bin');
  mkdirSync(bin, { recursive: true });
  writeFileSync(join(bin, 'spacetimedb-cli'), Buffer.from([0x7f, 0x45, 0x4c, 0x46, 1]));
  writeFileSync(join(bin, 'spacetimedb-standalone'), Buffer.from([0x7f, 0x45, 0x4c, 0x46, 2]));
  return root;
}

function write(root: string, manifest: unknown): void {
  writeFileSync(join(root, 'container', 'spacetimedb-binaries.json'),
    `${JSON.stringify(manifest, null, 2)}\n`);
}

test('binary provenance verifies both exact Linux binaries and their release', () => {
  const root = fixture();
  try {
    const manifest = createBinaryProvenance(root, releaseOrigin('2.16.3'));
    write(root, manifest);
    assert.deepEqual(manifest.origin, { kind: 'release', version: '2.16.3' });
    assert.deepEqual(verifyBinaryProvenance(root), manifest);

    writeFileSync(join(root, 'container', 'bin', 'spacetimedb-cli'),
      Buffer.from([0x7f, 0x45, 0x4c, 0x46, 3]));
    assert.throws(() => verifyBinaryProvenance(root),
      /spacetimedb-cli checksum does not match provenance/);

    writeFileSync(join(root, 'container', 'bin', 'spacetimedb-cli'),
      Buffer.from([0x7f, 0x45, 0x4c, 0x46, 1]));
    writeFileSync(join(root, 'container', 'bin', 'spacetimedb-standalone'),
      Buffer.from([0x7f, 0x45, 0x4c, 0x46, 4]));
    assert.throws(() => verifyBinaryProvenance(root),
      /spacetimedb-standalone checksum does not match provenance/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('binary provenance records a checkout build and rejects a malformed origin or an unbuilt checkout', () => {
  const root = fixture();
  try {
    const checkout = createBinaryProvenance(root, checkoutOrigin(SOURCE));
    write(root, checkout);
    assert.deepEqual(verifyBinaryProvenance(root).origin,
      { kind: 'checkout', builderImage: RUST_BUILDER_IMAGE, source: SOURCE });
    assert.throws(() => createBinaryProvenance(root, releaseOrigin('latest')),
      /release version must be x\.y\.z/);
    write(root, { ...checkout, origin: { ...checkout.origin, builderImage: 'rust:latest' } });
    assert.throws(() => verifyBinaryProvenance(root), /pinned Rust builder image/);
    write(root, { ...checkout, origin: checkoutOrigin({ ...SOURCE, files: 0 }) });
    assert.throws(() => verifyBinaryProvenance(root), /file count must be a positive integer/);
    write(root, { ...checkout, schemaVersion: 2 });
    assert.throws(() => verifyBinaryProvenance(root), /unsupported binary provenance schema/);
    write(root, { schemaVersion: 1, status: 'unbuilt' });
    assert.throws(() => verifyBinaryProvenance(root), /pnpm run build:linux-cli/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('binary source identity uses canonical Git content across checkout line endings', () => {
  const root = mkdtempSync(join(tmpdir(), 'stack-bench-binary-source-'));
  const cargo = join(root, 'Cargo.toml');
  const main = join(root, 'crates', 'cli', 'src', 'main.rs');
  mkdirSync(dirname(main), { recursive: true });
  writeFileSync(join(root, '.gitattributes'), '* text=auto\n');
  writeFileSync(cargo, '[workspace]\n');
  writeFileSync(main, 'fn main() {}\n');
  const git = (args: string[]): string => execFileSync('git', ['-C', root, ...args], {
    encoding: 'utf8', windowsHide: true,
  });
  try {
    git(['init', '--quiet']);
    git(['config', 'user.email', 'stack-bench@example.invalid']);
    git(['config', 'user.name', 'StackBench']);
    git(['config', 'core.autocrlf', 'false']);
    git(['add', '.gitattributes', 'Cargo.toml', 'crates/cli/src/main.rs']);
    git(['commit', '--quiet', '-m', 'fixture']);
    const before = binarySourceIdentity(root);

    git(['config', 'core.autocrlf', 'true']);
    rmSync(cargo);
    rmSync(main);
    git(['checkout', '--', 'Cargo.toml', 'crates/cli/src/main.rs']);
    assert.match(readFileSync(main, 'utf8'), /\r\n/);
    assert.equal(git(['status', '--porcelain=v1', '--', 'Cargo.toml', 'crates']).trim(), '');
    assert.equal(binarySourceIdentity(root).sha256, before.sha256);

    writeFileSync(main, 'fn main() { println!("changed"); }\n');
    assert.throws(() => binarySourceIdentity(root),
      /binary source paths are not clean/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('binary provenance refuses a source change during the build', () => {
  assert.doesNotThrow(() => assertBinarySourceUnchanged(SOURCE, { ...SOURCE }));
  assert.throws(() => assertBinarySourceUnchanged(SOURCE,
    { ...SOURCE, sha256: 'c'.repeat(64) }), /source changed during the build/);
  assert.throws(() => assertBinarySourceUnchanged(SOURCE,
    { ...SOURCE, revision: 'd'.repeat(40) }), /source changed during the build/);
  assert.throws(() => assertBinarySourceUnchanged(SOURCE,
    { ...SOURCE, files: SOURCE.files + 1 }), /source changed during the build/);
  assert.throws(() => createBinaryProvenance('unused',
    checkoutOrigin({ ...SOURCE, files: 0 })), /file count must be a positive integer/);
});

test('controller takes Spacetime from a pinned release unless a local build asks for the checkout', () => {
  const dockerfile = readFileSync(join(STACK_BENCH_ROOT, 'appliance',
    'Controller.Dockerfile'), 'utf8');
  assert.match(dockerfile, /^ARG SPACETIME_DEPS=release$/m);
  assert.match(dockerfile, /^FROM spacetime-\$\{SPACETIME_DEPS\} AS stack-bench-build$/m);
  assert.match(dockerfile, /ADD --checksum=sha256:[a-f0-9]{64} \\\n {4}https:\/\/github\.com\/clockworklabs\/SpacetimeDB\/releases\/download\/v2\.16\.3\//);
  assert.match(dockerfile, /ADD --chmod=0644 --checksum=sha256:[a-f0-9]{64} \\\n {4}https:\/\/registry\.npmjs\.org\/spacetimedb\/-\/spacetimedb-2\.16\.3\.tgz/);
  assert.match(dockerfile, /record-release \\\n\s+--root \/workspace\/tools\/stack-bench --version 2\.16\.3/);
  assert.match(dockerfile, /COPY --from=binary-build \/binaries\//);
  assert.match(dockerfile, /binary-provenance\.js record-checkout/);
  const verify = dockerfile.indexOf('binary-provenance.js verify');
  const install = dockerfile.indexOf('install -m 0555 container/bin/spacetimedb-cli');
  assert.equal(verify >= 0 && install > verify, true);
  assert.doesNotMatch(dockerfile, /^COPY .*container\/bin\/spacetimedb-/m);
  assert.match(dockerfile, new RegExp(RUST_BUILDER_IMAGE.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')));
});
