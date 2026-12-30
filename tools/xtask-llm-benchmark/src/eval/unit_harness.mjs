// Compile each variant in a separate directory. Only a test assertion (not a
// compiler failure, timeout, or container crash) can reject a broken module.
import { spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import {
  chmodSync,
  copyFileSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { SANDBOX, removeContainer } from './client_transport.mjs';

const [task, language, submission] = process.argv.slice(2);
const code = readFileSync(
  join(task, 'server', language + '.txt'),
  'utf8'
).replaceAll('\r\n', '\n');
const faults = JSON.parse(
  readFileSync(join(task, 'mutants', language + '.json'), 'utf8')
);
const options = { timeout: 60000, maxBuffer: 1024 * 1024, encoding: 'utf8' };
const here = import.meta.dirname;

function prepare(dir, source) {
  if (language === 'rust') {
    writeFileSync(join(dir, 'candidate.rs'), readFileSync(submission), {
      mode: 0o644,
    });
    writeFileSync(
      join(dir, 'main.rs'),
      source +
        `
mod candidate;
fn main() {
    if std::panic::catch_unwind(candidate::check).is_err() { std::process::exit(42); }
    println!("TEST_OK");
}`
    );
    return [
      'llm-eval-rust',
      'sh',
      '-ec',
      'rustc --edition=2024 -L dependency="$DEPS" --extern spacetimedb=$(echo "$DEPS"/libspacetimedb-*.rlib) main.rs -o /tmp/test || exit 41; exec /tmp/test',
    ];
  }
  if (language === 'csharp') {
    writeFileSync(join(dir, 'Candidate.cs'), readFileSync(submission), {
      mode: 0o644,
    });
    copyFileSync(join(here, 'native/tests.csproj'), join(dir, 'tests.csproj'));
    writeFileSync(join(dir, 'Module.cs'), source);
    writeFileSync(
      join(dir, 'Program.cs'),
      `
try { Tests.Check(); Console.WriteLine("TEST_OK"); }
catch (Exception e) { Console.Error.WriteLine(e); return 42; }
return 0;`
    );
    return [
      'llm-eval-csharp',
      'sh',
      '-ec',
      'cp /app/* /tmp/; cd /tmp; dotnet build --disable-build-servers -o bin/check || exit 41; exec dotnet bin/check/tests.dll',
    ];
  }
  copyFileSync(submission, join(dir, 'candidate.ts'));
  writeFileSync(join(dir, 'module.ts'), source);
  writeFileSync(
    join(dir, 'client.ts'),
    `import { check } from './candidate';
declare const process: { exit(code: number): never; stdout: { write(value: string): void }; stderr: { write(value: string): void } };
try { await check(); process.stdout.write('TEST_OK'); }
catch (e) { process.stderr.write(String(e)); process.exit(42); }`
  );
  const build = spawnSync(
    process.execPath,
    [
      join(here, 'build_client.mjs'),
      resolve(here, '../../../../crates/bindings-typescript'),
      dir,
      'test',
    ],
    options
  );
  if (build.error) throw build.error;
  if (build.status !== 0) {
    console.error(build.stdout, build.stderr);
    return null;
  }
  return ['node:22-bookworm-slim', 'node', '/app/client.mjs'];
}

function run(source) {
  const dir = mkdtempSync(join(dirname(submission), 'test-'));
  const name = 'llm-test-' + randomUUID();
  try {
    const program = prepare(dir, source);
    if (!program) return 41;
    const [image, ...args] = program;
    const bind = language === 'typescript' ? join(dir, 'dist') : dir;
    // Allow the container user to read the temporary project.
    chmodSync(bind, 0o755);
    const result = spawnSync(
      'docker',
      [
        'run',
        ...SANDBOX,
        '--name',
        name,
        '--network=none',
        '--pids-limit=192',
        '--memory=2g',
        '--cpus=2',
        '--tmpfs=/tmp:rw,exec,nosuid,size=512m,mode=1777',
        '--env=HOME=/tmp',
        '--env=XDG_DATA_HOME=/tmp',
        '--mount',
        'type=bind,source=' + bind + ',target=/app,readonly',
        '--workdir=/app',
        image,
        'timeout',
        '--kill-after=2',
        '45',
        'sh',
        '-ec',
        'echo TEST_STARTED; exec "$@"',
        'sh',
        ...args,
      ],
      options
    );
    if (result.error) {
      removeContainer(name);
      if (
        result.error.code === 'ENOBUFS' &&
        result.stdout?.startsWith('TEST_STARTED\n')
      ) {
        console.error('Test output exceeded the limit');
        return 1;
      }
      throw result.error;
    }
    // Docker can exit with the same status as a failed submission.
    if (
      !result.stdout.startsWith('TEST_STARTED\n') ||
      result.status === null ||
      [125, 126, 127].includes(result.status)
    )
      throw new Error(
        `Test container failed (${result.status}): ${result.stderr}`
      );
    if (result.status === 0 && result.stdout.trimEnd().endsWith('TEST_OK'))
      return 0;
    if (result.status === 42) {
      if (source === code) console.error(result.stdout, result.stderr);
      return 42;
    }
    const diagnostic = `${language} test process exited ${result.status}: ${result.stdout}${result.stderr}`;
    console.error(diagnostic);
    return result.status === 41 ? 41 : 1;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function fail(message) {
  console.error(message);
  if (!process.exitCode) console.log('TEST_FAILED');
  process.exitCode = 1;
}

if (!faults.length) throw new Error('no faults configured');
if (run(code) !== 0) {
  fail('Submission did not pass the supplied module');
} else {
  for (const [label, before, after] of faults) {
    if (code.split(before).length !== 2 || before === after)
      throw new Error('invalid fault: ' + label);
    const result = run(code.replace(before, () => after));
    if (result === 41) throw new Error('fault did not compile: ' + label);
    if (result !== 42) fail('Missed: ' + label);
    else console.error('Caught: ' + label);
  }
}
if (!process.exitCode) console.log('TEST_PASSED');
