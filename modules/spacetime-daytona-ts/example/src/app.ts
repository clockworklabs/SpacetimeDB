import './style.css';
import { DbConnection, tables } from './module_bindings/app';
import type { RunStatus, SandboxStatus } from './module_bindings/app/types';
import { RunSelection } from './selection';
import { presets } from './presets';

const $ = <T extends HTMLElement = HTMLElement>(id: string) =>
  document.getElementById(id) as T;
const create = $<HTMLButtonElement>('create');
const remove = $<HTMLButtonElement>('delete');
const run = $<HTMLButtonElement>('run');
const command = $<HTMLTextAreaElement>('command');
const error = $('error');
const connection = $('connection');
const output = $('output');
const retry = $<HTMLButtonElement>('retry-output');
const runs = new RunSelection();
let createKey: string | undefined;
let ready = false;
let busy = false;
let outputAttempt = '';
let outputRequest = 0;
let loadingOutput = false;
let outputTruncated = false;
command.value = presets.report.code;

function showError(cause: unknown) {
  const message = cause instanceof Error ? cause.message : String(cause);
  error.textContent = message.includes('daytona.invalid_command')
    ? 'Check for null characters or shorten the code to fit the 4 KiB command limit.'
    : message;
}

const config: { spacetimeUri: string; databaseName: string } = await (
  await fetch('/api/config')
).json();
const tokenKey = `daytona:${config.spacetimeUri}:${config.databaseName}`;
const db = DbConnection.builder()
  .withUri(config.spacetimeUri)
  .withDatabaseName(config.databaseName)
  .withToken(localStorage.getItem(tokenKey) ?? undefined)
  .onConnect((ctx, identity, token) => {
    localStorage.setItem(tokenKey, token);
    $('grant').textContent =
      `spacetime call --server ${config.spacetimeUri.replace(/^ws/, 'http')} ${config.databaseName} grant_access '"${identity.toHexString()}"'`;
    ctx
      .subscriptionBuilder()
      .onApplied(() => {
        // Only one command can run at a time, so an active command is the newest.
        for (const { id } of ctx.db.myExecutions.iter()) {
          if (runs.selected === undefined || id > runs.selected)
            runs.selected = id;
        }
        ready = true;
        connection.hidden = true;
        render();
      })
      .onError(ctx => showError(ctx.event))
      .subscribe([tables.canManage, tables.mySandboxes, tables.myExecutions]);
  })
  .onConnectError((_ctx, cause) => {
    connection.textContent = 'Connection failed';
    connection.hidden = false;
    showError(cause);
  })
  .onDisconnect(() => {
    ready = false;
    connection.textContent = 'Disconnected';
    connection.hidden = false;
    render();
  })
  .build();

for (const [id, preset] of Object.entries(presets)) {
  $(`load-${id}`).onclick = () => {
    command.value = preset.code;
    render();
    command.focus();
  };
}
command.oninput = () => render();

function sandboxRows() {
  return [...db.db.mySandboxes.iter()].sort((a, b) => (a.id > b.id ? -1 : 1));
}

function sandboxLabel(
  active: SandboxStatus | undefined,
  latest: SandboxStatus | undefined
) {
  if (!active) return latest?.error ? `Creation failed: ${latest.error}` : '';
  if (active.deleteRequested || active.state.tag === 'Deleting')
    return 'Deleting sandbox';
  if (active.state.tag === 'Unavailable') return 'Sandbox unavailable';
  if (active.state.tag === 'Unknown')
    return 'Sandbox state unknown. Check it in Daytona.';
  if (active.state.tag !== 'Ready') return 'Creating sandbox';
  return active.expiresAt
    ? `Expires at ${active.expiresAt.toDate().toLocaleTimeString([], { timeStyle: 'short' })}`
    : '';
}

function render() {
  const sandboxes = sandboxRows();
  const active = sandboxes.find(row => row.state.tag !== 'Deleted');
  const allowed = ready && db.db.canManage.count() > 0;
  const executions = [...db.db.myExecutions.iter()];
  const current = ready
    ? executions.find(row => row.id === runs.selected)
    : undefined;
  const usable = active?.state.tag === 'Ready' && !active.deleteRequested;
  const running = executions.some(
    row =>
      row.sandboxId === active?.id &&
      (!row.finished || row.state.tag === 'Unknown')
  );
  const canStop =
    current && !current.finished && current.state.tag !== 'Unknown';
  const tooLong = new TextEncoder().encode(command.value).length > 4096;

  $('access').hidden = !ready || allowed;
  if (ready) $('workspace').hidden = !allowed;
  $('sandbox').textContent = sandboxLabel(active, sandboxes[0]);
  $('hint').textContent = !active
    ? 'Uses Daytona credits for 10 minutes'
    : tooLong
      ? 'Shorten the code to 4 KiB or less'
      : '';
  create.hidden = Boolean(active);
  create.disabled = busy || !ready;
  remove.hidden = !allowed || !active;
  remove.disabled = busy || Boolean(active?.deleteRequested);
  run.hidden = !active;
  run.textContent = canStop ? 'Stop' : 'Run';
  run.disabled =
    busy ||
    !ready ||
    !usable ||
    (canStop
      ? current.cancelRequested
      : running || tooLong || !command.value.trim());

  const parent = sandboxes.find(row => row.id === current?.sandboxId);
  const canLoad =
    allowed &&
    Boolean(
      current?.hasOutput &&
        parent &&
        parent.state.tag !== 'Deleted' &&
        !parent.deleteRequested
    );
  retry.disabled = !canLoad || loadingOutput;
  retry.onclick = () => {
    if (canLoad && current) void loadOutput(current.id);
  };
  const attempt = `${current?.id}:${current?.state.tag}:${current?.error}:${canLoad}`;
  if (outputAttempt !== attempt) {
    outputAttempt = attempt;
    outputRequest++;
    loadingOutput = false;
    outputTruncated = false;
    retry.hidden = true;
    output.textContent = '';
    if (canLoad && current) void loadOutput(current.id);
    else if (current?.finished)
      output.textContent = current.hasOutput
        ? 'The output was deleted with its sandbox.'
        : 'This run has no output.';
  }
  const failed = current?.finished && current.state.tag !== 'Succeeded';
  $('result-meta').className = failed ? 'failed' : '';
  $('result-meta').textContent = resultLabel(current);
}

function resultLabel(current: RunStatus | undefined): string {
  if (!current) return '';
  if (current.state.tag === 'Unknown')
    return 'Outcome unknown. Check the sandbox in Daytona.';
  if (!current.finished)
    return current.cancelRequested ? 'Stopping' : 'Running';
  if (current.state.tag === 'Succeeded')
    return outputTruncated ? 'Output shortened' : '';
  if (current.error === 'daytona.command_timeout') return 'Timed out';
  return (
    current.error ??
    (current.exitCode === undefined
      ? current.state.tag
      : `Exit code ${current.exitCode}`)
  );
}

async function loadOutput(id: bigint) {
  if (loadingOutput) return;
  const request = ++outputRequest;
  loadingOutput = true;
  retry.hidden = true;
  try {
    const result = await db.procedures.getCommandOutput({ executionId: id });
    if (request !== outputRequest) return;
    output.textContent = result.output || '(No output)';
    outputTruncated = result.truncated;
  } catch (cause) {
    if (request !== outputRequest) return;
    output.textContent = cause instanceof Error ? cause.message : String(cause);
    retry.hidden = false;
  } finally {
    if (request === outputRequest) {
      loadingOutput = false;
      render();
    }
  }
}

async function action(work: () => Promise<void>) {
  busy = true;
  error.textContent = '';
  render();
  try {
    await work();
  } catch (cause) {
    showError(cause);
  } finally {
    busy = false;
    render();
  }
}
create.onclick = () =>
  void action(async () => {
    createKey ??= crypto.randomUUID();
    try {
      await db.procedures.createSandbox({ requestKey: createKey });
    } catch (cause) {
      if (createKey) throw cause;
    }
    createKey = undefined;
    runs.reset();
  });
remove.onclick = () => {
  const active = sandboxRows().find(row => row.state.tag !== 'Deleted');
  if (
    active &&
    confirm('Delete this sandbox and its files? Running work will stop.')
  )
    void action(() => db.reducers.deleteSandbox({ sandboxId: active.id }));
};
$('run-form').addEventListener('submit', event => {
  event.preventDefault();
  if (run.disabled) return;
  const current = [...db.db.myExecutions.iter()].find(
    r => r.id === runs.selected
  );
  if (current && !current.finished) {
    void action(() => db.reducers.cancelExecution({ executionId: current.id }));
    return;
  }
  const sandbox = [...db.db.mySandboxes.iter()].find(
    row => row.state.tag === 'Ready' && !row.deleteRequested
  );
  if (sandbox)
    void action(async () => {
      await runs.submit(sandbox.id, command.value, args =>
        db.procedures.runPython(args)
      );
    });
});
db.db.mySandboxes.onInsert(() => {
  // The subscription can confirm creation even if the procedure reply is lost.
  if (createKey) error.textContent = '';
  createKey = undefined;
  render();
});
db.db.mySandboxes.onUpdate(render);
db.db.mySandboxes.onDelete(render);
db.db.myExecutions.onInsert((_, row) => {
  if (runs.confirm(row)) error.textContent = '';
  render();
});
db.db.myExecutions.onUpdate(render);
db.db.myExecutions.onDelete(render);
db.db.canManage.onInsert(render);
db.db.canManage.onDelete(render);
