// Boots the playground: a Debian guest in unkernel with SpacetimeDB running
// in it. This module is only loaded in the browser, when the reader starts
// the playground.

import type { KernelInstance as Kernel } from 'unkernel';
import { readTar } from './tar';

export const PROJECT_DIR = '/home/user/tutorial';
export const MODULE_FILE = `${PROJECT_DIR}/src/index.ts`;

// unkernel's default PATH, with the spacetime CLI in front.
const PATH = [
  '/opt/spacetime',
  '/run/kw/bin',
  '/home/user/.local/bin',
  '/usr/local/sbin',
  '/usr/local/bin',
  '/usr/sbin',
  '/usr/bin',
  '/sbin',
  '/bin',
  '/usr/lib/kw/bin',
].join(':');

export const GUEST_ENV = { PATH };

// Runs once, before the terminals open: unpack the project, start the
// server in the background, log in to it, and make it the CLI's default
// server so the tutorial's commands don't need `--server`.
const SETUP = `
set -e
tar xzf /opt/playground/tutorial.tar.gz -C ~
echo "PS1='\\[\\e[1;32m\\]\\w\\[\\e[0m\\] \\$ '" >> ~/.bashrc
setsid -f spacetime start > ~/.spacetime-server.log 2>&1 < /dev/null
i=0
until spacetime server ping local > /dev/null 2>&1; do
  i=$((i + 1))
  if [ $i -gt 300 ]; then
    echo "SpacetimeDB did not start:" >&2
    tail -20 ~/.spacetime-server.log >&2
    exit 1
  fi
  sleep 0.2
done
spacetime login --server-issued-login local > /dev/null 2>&1
spacetime server set-default local > /dev/null 2>&1
`;

export interface BootProgress {
  /** 0 to 1. */
  fraction: number;
  message: string;
}

export interface BootOptions {
  /** The URL of the folder that holds the playground's files, ending in a slash. */
  assetsUrl: string;
  /** The module source to start with. */
  moduleSource: string;
  onProgress(progress: BootProgress): void;
}

export async function boot({ assetsUrl, moduleSource, onProgress }: BootOptions): Promise<Kernel> {
  const { checkSupport, createKernel, MemoryFs } = await import('unkernel');

  const support = await checkSupport();
  if (!support.ok) {
    throw new UnsupportedBrowserError(support.problems);
  }

  // Track the downloads together so the bar moves smoothly. The sizes are
  // only for weighting; the real ones come from Content-Length.
  const loaded = { spacetime: 0, project: 0, kernel: 0 };
  const total = { spacetime: 70e6, project: 8e6, kernel: 13e6 };
  const report = (message: string) => {
    const sum = (o: typeof loaded) => o.spacetime + o.project + o.kernel;
    // Downloads fill 90% of the bar; booting and starting the server fill the rest.
    onProgress({ fraction: (0.9 * sum(loaded)) / sum(total), message });
  };

  report('Downloading SpacetimeDB');
  const [spacetimeTar, projectTar] = await Promise.all([
    fetchBytes(`${assetsUrl}spacetime.tar.gz`, { gunzip: true }, (n, t) => {
      loaded.spacetime = n;
      if (t) total.spacetime = t;
      report('Downloading SpacetimeDB');
    }),
    fetchBytes(`${assetsUrl}tutorial.tar.gz`, { gunzip: false }, (n, t) => {
      loaded.project = n;
      if (t) total.project = t;
      report('Downloading SpacetimeDB');
    }),
  ]);

  // Serve the release's binaries to the guest from memory, executable, with
  // a `spacetime` link like the installer makes.
  const spacetimeFs = new MemoryFs();
  for (const file of readTar(spacetimeTar)) {
    spacetimeFs.writeFile(`/${file.path}`, file.data, { mode: file.mode || 0o755 });
  }
  spacetimeFs.writeLink('/spacetime', 'spacetimedb-cli');

  const vm = await createKernel({
    distro: `${assetsUrl}debian.erofs`,
    memoryMiB: 1536,
    worker: false,
    mounts: {
      '/opt/spacetime': spacetimeFs,
      '/opt/playground': { 'tutorial.tar.gz': projectTar },
    },
    onProgress: (p) => {
      if (p.stage === 'download' && p.what === 'kernel') {
        loaded.kernel = p.loaded;
        if (p.total) total.kernel = p.total;
        report('Downloading the Linux kernel');
      }
    },
  });

  onProgress({ fraction: 0.93, message: 'Starting SpacetimeDB' });
  const setup = await vm.exec('sh', ['-c', SETUP], { env: GUEST_ENV });
  if (setup.exitCode !== 0) {
    throw new Error(`Setting up the playground failed:\n${setup.stderr || setup.stdout}`);
  }
  await writeModule(vm, moduleSource);
  onProgress({ fraction: 1, message: 'Ready' });
  return vm;
}

/** Writes the editor's contents to the module's src/index.ts in the guest. */
export async function writeModule(vm: Kernel, source: string): Promise<void> {
  const result = await vm.exec('sh', ['-c', `cat > ${MODULE_FILE}`], { input: source });
  if (result.exitCode !== 0) {
    throw new Error(`Saving the module failed: ${result.stderr}`);
  }
}

export class UnsupportedBrowserError extends Error {
  constructor(readonly problems: string[]) {
    super(`This browser can't run the playground: ${problems.join('; ')}`);
  }
}

async function fetchBytes(
  url: string,
  { gunzip }: { gunzip: boolean },
  onProgress: (loaded: number, total: number) => void
): Promise<Uint8Array> {
  const res = await fetch(url);
  if (!res.ok || !res.body) {
    throw new Error(`Downloading ${url} failed: ${res.status} ${res.statusText}`);
  }
  const total = Number(res.headers.get('Content-Length')) || 0;
  let loaded = 0;
  let body: ReadableStream<Uint8Array> = res.body.pipeThrough(
    new TransformStream<Uint8Array, Uint8Array>({
      transform(chunk, controller) {
        loaded += chunk.byteLength;
        onProgress(loaded, total);
        controller.enqueue(chunk);
      },
    })
  );
  if (gunzip) {
    body = body.pipeThrough(new DecompressionStream('gzip') as unknown as TransformStream<Uint8Array, Uint8Array>);
  }
  return new Uint8Array(await new Response(body).arrayBuffer());
}
