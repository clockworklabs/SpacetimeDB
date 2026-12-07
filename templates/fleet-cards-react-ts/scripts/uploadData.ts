import { execFileSync } from 'node:child_process';
import { readdirSync, statSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadEnv } from 'vite';

const DATA_DIR = 'spacetimedb/data';
const BATCH_BYTES = 1_000_000;

// A folder's name is the kind of its files. A top-level file is its own kind.
function* dataFiles() {
  for (const entry of readdirSync(DATA_DIR, { withFileTypes: true })) {
    const path = join(DATA_DIR, entry.name);
    if (entry.isDirectory()) {
      for (const file of readdirSync(path).filter(f => f.endsWith('.ts'))) {
        const key = basename(file, '.ts');
        yield { kind: entry.name, key, path: join(path, file) };
      }
    } else if (entry.name.endsWith('.ts')) {
      const key = basename(entry.name, '.ts');
      yield { kind: key, key, path };
    }
  }
}

export async function uploadData(env: Record<string, string>) {
  const host = (env.VITE_SPACETIMEDB_HOST ?? 'ws://localhost:3000').replace(
    /^ws/,
    'http'
  );
  const db = env.VITE_SPACETIMEDB_DB_NAME ?? 'fleet-cards-react-ts';
  const login = execFileSync('spacetime', ['login', 'show', '--token'], {
    encoding: 'utf8',
  });
  const token = login.match(/ is (\S+)/)?.[1];
  if (!token) throw new Error('Log in with `spacetime login`');

  const call = async (reducer: string, args: unknown[] = []) => {
    const response = await fetch(`${host}/v1/database/${db}/call/${reducer}`, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${token}`,
        'Content-Type': 'application/json',
      },
      body: JSON.stringify(args),
    });
    if (!response.ok) throw new Error(await response.text());
  };

  await call('clear_staged_data');
  let batch: { kind: string; key: string; json: string }[] = [];
  let bytes = 0;
  let count = 0;
  for (const { kind, key, path } of dataFiles()) {
    // The version makes a long-running dev server import an edited file again.
    const url = `${pathToFileURL(resolve(path))}?v=${statSync(path).mtimeMs}`;
    const value = await import(url).then(
      module => module.default,
      (error: Error) => {
        throw new Error(`${path}: ${error.message}`);
      }
    );
    if (value === undefined) throw new Error(`${path}: no default export`);
    const json = JSON.stringify(value);
    batch.push({ kind, key, json });
    bytes += json.length;
    count++;
    if (bytes >= BATCH_BYTES) {
      await call('stage_data', [batch]);
      batch = [];
      bytes = 0;
    }
  }
  if (batch.length > 0) await call('stage_data', [batch]);
  await call('commit_staged_data');
  return `${count} data files to ${db} at ${host}`;
}

if (import.meta.filename === process.argv[1]) {
  const mode = process.argv[2] ?? 'development';
  uploadData(loadEnv(mode, process.cwd(), '')).then(
    uploaded => console.log(`Uploaded ${uploaded}`),
    error => {
      console.error(`Data upload failed: ${error.message}`);
      process.exitCode = 1;
    }
  );
}
