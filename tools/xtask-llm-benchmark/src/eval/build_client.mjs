import {
  cpSync,
  mkdirSync,
  realpathSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { pathToFileURL } from 'node:url';
import { join, resolve, sep } from 'node:path';
import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';

const [sdkArg, projectArg, mode] = process.argv.slice(2);
const sdk = resolve(sdkArg);
const project = resolve(projectArg);
const tests = mode === 'test';
mkdirSync(join(project, 'node_modules'), { recursive: true });
symlinkSync(
  sdk,
  join(project, 'node_modules/spacetimedb'),
  process.platform === 'win32' ? 'junction' : 'dir'
);
writeFileSync(
  join(project, 'tsconfig.json'),
  JSON.stringify({
    compilerOptions: {
      target: 'ES2022',
      module: 'ESNext',
      moduleResolution: 'Bundler',
      strict: true,
      skipLibCheck: true,
      types: tests ? ['node'] : [],
      typeRoots: [join(sdk, '../../node_modules/@types')],
      noEmit: true,
    },
    include: ['**/*.ts'],
    exclude: ['node_modules'],
  })
);
const result = spawnSync(
  process.execPath,
  [join(sdk, 'node_modules/typescript/bin/tsc'), '-p', project],
  { stdio: 'inherit' }
);
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
if (result.status === 0) {
  const { build } = createRequire(
    realpathSync(join(sdk, 'node_modules/tsup/package.json'))
  )('esbuild');
  const plugins = [];
  if (tests) {
    const dir = join(sdk, 'dist/server/test-utils');
    cpSync(
      join(dir, 'portable-datastore-wasm'),
      join(project, 'dist/portable-datastore-wasm'),
      { recursive: true }
    );
    const { spacetimedbModuleTestPlugin } = await import(
      pathToFileURL(join(dir, 'vitest.mjs'))
    );
    const plugin = spacetimedbModuleTestPlugin();
    plugins.push({
      name: plugin.name,
      setup(builder) {
        builder.onResolve({ filter: /^spacetime:sys@2\./ }, () => ({
          path: 'sys',
          namespace: 'test',
        }));
        builder.onLoad({ filter: /^sys$/, namespace: 'test' }, () => ({
          contents: plugin.load('\0spacetimedb-module-test-sys'),
        }));
      },
    });
  }
  const { metafile } = await build({
    plugins,
    entryPoints: [join(project, 'client.ts')],
    bundle: true,
    platform: 'node',
    format: tests ? 'esm' : 'cjs',
    outfile: join(project, tests ? 'dist/client.mjs' : 'dist/client.cjs'),
    metafile: true,
    absWorkingDir: project,
  });
  // Bundled files can reach batch records, so nothing outside the task may be embedded.
  const allowed = [project, sdk, join(sdk, '../../node_modules')].map(
    root => realpathSync(root) + sep
  );
  for (const input of Object.keys(metafile.inputs)) {
    if (tests && input === 'test:sys') continue;
    const path = realpathSync(resolve(project, input));
    if (!allowed.some(root => path.startsWith(root))) {
      throw new Error(`client imports a file outside the project: ${input}`);
    }
  }
}
