import { execFileSync } from 'node:child_process';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';

// Tooling that ignores package.json `exports` (TypeScript `moduleResolution:
// node`, Jest 27, webpack 4, ...) must still resolve `spacetimedb/schema`.
// Exercise the packed package, since the stub only matters once published.
// Checks the built `dist`, so run `pnpm build` first (CI does).
const packageRoot = resolve(__dirname, '..');
const require = createRequire(import.meta.url);
let workDir: string;
let installed: string;

beforeAll(() => {
  workDir = mkdtempSync(join(tmpdir(), 'spacetimedb-node10-'));
  const npmCache = join(workDir, 'npm-cache');
  const packed = JSON.parse(
    execFileSync(
      'npm',
      // `--dry-run=false` because the release dry-run sets npm_config_dry_run,
      // which would make `npm pack` report a tarball without writing it.
      [
        'pack',
        '--dry-run=false',
        '--json',
        '--ignore-scripts',
        '--pack-destination',
        workDir,
      ],
      {
        cwd: packageRoot,
        encoding: 'utf8',
        env: { ...process.env, npm_config_cache: npmCache },
      }
    )
  );
  // npm >= 12 keys the --json result by package name instead of using an array.
  const pack = Array.isArray(packed) ? packed[0] : Object.values(packed)[0];
  const modules = join(workDir, 'node_modules');
  installed = join(modules, 'spacetimedb');
  mkdirSync(installed, { recursive: true });
  execFileSync('tar', [
    '-xzf',
    join(workDir, pack.filename),
    '-C',
    installed,
    '--strip-components=1',
  ]);
  // Make the package's runtime dependencies resolvable.
  const manifest = JSON.parse(
    readFileSync(join(packageRoot, 'package.json'), 'utf8')
  );
  for (const dep of Object.keys(manifest.dependencies)) {
    const source = join(packageRoot, 'node_modules', dep);
    if (existsSync(source)) symlinkSync(source, join(modules, dep));
  }
}, 120_000);

afterAll(() => {
  if (workDir) rmSync(workDir, { recursive: true, force: true });
});

test('packed package ships the schema stub', () => {
  const stub = JSON.parse(
    readFileSync(join(installed, 'schema/package.json'), 'utf8')
  );
  expect(stub.main).toBe('../dist/schema/index.cjs');
  expect(stub.types).toBe('../dist/schema/index.d.ts');
});

test('spacetimedb/schema typechecks under moduleResolution node', () => {
  writeFileSync(
    join(workDir, 'client.ts'),
    `import { schema, table, t } from 'spacetimedb/schema';
import { createClient } from 'spacetimedb';
const s = schema({ person: table({ public: true }, t.row({ name: t.string() })) });
export const client = createClient({ default: s });
export const sql: string = client.tables.person.toSql();
// @ts-expect-error the schema entry has no such export
void schema.missingExport;
`
  );
  writeFileSync(
    join(workDir, 'tsconfig.json'),
    JSON.stringify({
      compilerOptions: {
        strict: true,
        skipLibCheck: true,
        noEmit: true,
        target: 'ES2022',
        lib: ['ES2022', 'DOM'],
        module: 'CommonJS',
        moduleResolution: 'node10',
      },
      files: ['client.ts'],
    })
  );
  const tsc = require.resolve('typescript/bin/tsc');
  try {
    execFileSync(process.execPath, [tsc, '-p', workDir], {
      encoding: 'utf8',
      stdio: 'pipe',
    });
  } catch (e: any) {
    throw new Error(`${e.stdout}${e.stderr}`);
  }
}, 120_000);

test('schema stub loads without package exports', () => {
  // Load the directory the way a resolver that ignores `exports` would.
  const out = execFileSync(
    process.execPath,
    [
      '-e',
      `const m = require(${JSON.stringify(join(installed, 'schema'))});
       if (typeof m.schema !== 'function' || typeof m.table !== 'function') process.exit(1);
       console.log('ok');`,
    ],
    { encoding: 'utf8' }
  );
  expect(out.trim()).toBe('ok');
});
