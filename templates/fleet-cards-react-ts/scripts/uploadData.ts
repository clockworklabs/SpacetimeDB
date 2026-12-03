import { execFileSync } from 'node:child_process';
import { readdirSync, readFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { loadEnv } from 'vite';

const DATA_DIR = 'spacetimedb/data';
const BATCH_BYTES = 1_000_000;

// A folder's name is the kind of its files. A file's name is its key.
function* dataFiles() {
  for (const entry of readdirSync(DATA_DIR, { withFileTypes: true })) {
    const path = join(DATA_DIR, entry.name);
    if (entry.isDirectory()) {
      for (const file of readdirSync(path).filter(f => f.endsWith('.json'))) {
        const key = basename(file, '.json');
        yield { kind: entry.name, key, path: join(path, file) };
      }
    } else if (entry.name.endsWith('.json')) {
      const key = basename(entry.name, '.json');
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
    const json = readFileSync(path, 'utf8');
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
  return count;
}

if (import.meta.filename === process.argv[1]) {
  uploadData(loadEnv('development', process.cwd(), '')).then(
    count => console.log(`Uploaded ${count} data files`),
    error => {
      console.error(`Data upload failed: ${error.message}`);
      process.exitCode = 1;
    }
  );
}
