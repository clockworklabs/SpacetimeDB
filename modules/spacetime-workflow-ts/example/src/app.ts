import '@spacetimedb/example-ui/styles.css';
import { DbConnection, tables, type ErrorContext } from './module_bindings/app';

type Source = { title: string; url: string };

interface ServerConfig {
  spacetimeUri: string;
  databaseName: string;
}

const TOKEN_KEY = 'dossier-token';
const RECONNECT_MILLIS = 2_000;
const STEP_LOST = 'workflow.step_lost';
const UPDATE_EVERY_SECONDS = 24 * 60 * 60;

const $ = <T extends HTMLElement = HTMLElement>(id: string) =>
  document.getElementById(id) as T;

let conn: DbConnection | null = null;
let activeId: bigint | null = null;
let view: 'list' | 'dossier' = 'dossier';
let selectNext = false;
const openSteps = new Set<bigint>();

function element<T extends keyof HTMLElementTagNameMap>(
  tag: T,
  className?: string,
  text?: string
): HTMLElementTagNameMap[T] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

let toastTimer: ReturnType<typeof setTimeout> | undefined;
function showError(error: unknown): void {
  const el = $('toast');
  el.classList.add('show');
  el.textContent = error instanceof Error ? error.message : String(error);
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('show'), 4000);
}

function button(className: string, label: string, onClick: () => void) {
  const node = element('button', className, label);
  node.type = 'button';
  node.addEventListener('click', onClick);
  return node;
}

function link(text: string, url: string) {
  const node = element('a', '', text);
  node.href = url;
  node.target = '_blank';
  node.rel = 'noopener noreferrer';
  return node;
}

function runOf(dossier: { runId: bigint }) {
  return [...conn!.db.myRuns.iter()].find(row => row.id === dossier.runId);
}

function isBusy(
  run:
    | { status: { tag: string }; waitingFor?: string; lastStep?: string }
    | undefined
): boolean {
  if (run?.status.tag === 'Waiting') return run.waitingFor !== 'plan-approved';
  return run?.status.tag === 'Running' && run.lastStep !== 'sleep';
}

function timeLabel(at: { microsSinceUnixEpoch: bigint }): string {
  return new Date(Number(at.microsSinceUnixEpoch / 1000n)).toLocaleString([], {
    dateStyle: 'medium',
    timeStyle: 'short',
  });
}

function renderList(): void {
  $('dossier-list').replaceChildren(
    ...[...conn!.db.myDossiers.iter()]
      .sort((a, b) => Number(b.id - a.id))
      .map(dossier => {
        const run = runOf(dossier);
        const item = element('li');
        const open = button('', '', () => {
          activeId = dossier.id;
          view = 'dossier';
          render();
        });
        open.setAttribute('aria-current', String(dossier.id === activeId));
        open.append(element('span', '', dossier.question));
        if (run?.waitingFor === 'plan-approved')
          open.append(element('small', 'attention', 'Approve the plan'));
        else if (isBusy(run)) open.append(element('small', '', 'Researching'));
        item.append(open);
        return item;
      })
  );
}

type Step = {
  id: bigint;
  step: string;
  attempt: number;
  status: { tag: string };
  error?: string;
};

function stepList(steps: Step[]): HTMLElement {
  const list = element('ol');
  for (const row of steps) {
    const item = element('li', '', row.step);
    const detail =
      row.error === STEP_LOST
        ? 'Interrupted'
        : (row.error ?? (row.attempt > 1 ? `Attempt ${row.attempt}` : ''));
    if (detail) item.append(element('small', '', detail));
    list.append(item);
  }
  return list;
}

function topicStatus(last: Step | undefined): [string, string] {
  if (!last) return ['active', 'Researching'];
  if (last.status.tag === 'Ok') return ['', ''];
  if (last.status.tag === 'GaveUp') return ['warn', 'Skipped'];
  return [
    'warn',
    last.error === STEP_LOST ? 'Interrupted, retrying' : 'Retrying',
  ];
}

function topicList(
  topics: string[],
  notes: { topic: string; summary?: string; sources: Source[] }[],
  steps?: Step[]
): HTMLElement {
  const list = element('ul', 'topics');
  topics.forEach((topic, index) => {
    const item = element('li');
    const header = element('header');
    header.append(element('h2', '', topic));
    if (steps) {
      const [kind, label] = topicStatus(
        steps.findLast(row => row.step === `Research #${index + 1}`)
      );
      if (label) header.append(element('small', kind, label));
    }
    item.append(header);
    const note = notes.find(row => row.topic === topic);
    if (note) {
      item.append(element('p', '', note.summary ?? 'No sources found.'));
      const links = element('div', 'links');
      links.append(
        ...note.sources.map(source => link(source.title, source.url))
      );
      if (note.sources.length > 0) item.append(links);
    }
    list.append(item);
  });
  return list;
}

// Drafts survive re-renders.
const drafts = new Map<bigint, string[]>();
const MAX_TOPICS = 8;

function planEditor(dossier: { id: bigint; topics: string[] }): HTMLElement {
  const editor = element('div', 'plan');
  const draft = drafts.get(dossier.id) ?? [...dossier.topics];
  drafts.set(dossier.id, draft);
  const rows = draft.map((topic, index) => {
    const row = element('div', 'plan-row');
    const input = element('input');
    input.value = topic;
    input.maxLength = 80;
    input.setAttribute('aria-label', `Topic ${index + 1}`);
    input.addEventListener('input', () => {
      draft[index] = input.value;
    });
    const remove = button('btn', '×', () => {
      draft.splice(index, 1);
      render();
    });
    remove.title = 'Remove topic';
    remove.setAttribute('aria-label', 'Remove topic');
    row.append(input, remove);
    return row;
  });
  const actions = element('div', 'actions');
  if (draft.length < MAX_TOPICS) {
    actions.append(
      button('btn', 'Add topic', () => {
        draft.push('');
        render();
        const inputs =
          document.querySelectorAll<HTMLInputElement>('.plan-row input');
        inputs[inputs.length - 1]?.focus();
      })
    );
  }
  actions.append(
    button('btn primary', 'Approve plan', () => {
      conn?.reducers
        .approvePlan({ dossierId: dossier.id, topics: draft })
        .then(() => drafts.delete(dossier.id))
        .catch(showError);
    })
  );
  actions.append(
    button('btn danger', 'Cancel', () => {
      conn?.reducers.cancelDossier({ dossierId: dossier.id }).catch(showError);
    })
  );
  editor.append(...rows, actions);
  return editor;
}

function citedText(text: string, sources: Source[]): HTMLElement {
  const report = element('p', 'report');
  for (const part of text.split(/(\[\d+\])/)) {
    const number = /^\[(\d+)\]$/.exec(part)?.[1];
    const source = number ? sources[Number(number) - 1] : undefined;
    if (!source) {
      report.append(part);
      continue;
    }
    const cite = link(part, source.url);
    cite.title = source.title;
    report.append(cite);
  }
  return report;
}

function sourceList(sources: Source[]): HTMLElement {
  const list = element('ol', 'sources');
  for (const source of sources) {
    const item = element('li');
    item.append(link(source.title, source.url));
    list.append(item);
  }
  return list;
}

function reportActions(
  dossier: {
    id: bigint;
    report?: string;
    reportSources: Source[];
    reportedAt?: { microsSinceUnixEpoch: bigint };
    updateEverySeconds: number;
    nextUpdateAt?: { microsSinceUnixEpoch: bigint };
  },
  idle: boolean
): HTMLElement {
  const actions = element('div', 'actions');
  const copy = button('btn', 'Copy', () => {
    const sources = dossier.reportSources
      .map((source, i) => `[${i + 1}] ${source.title} ${source.url}`)
      .join('\n');
    void navigator.clipboard
      .writeText(`${dossier.report}\n\nSources\n${sources}`)
      .then(() => {
        copy.textContent = 'Copied';
        setTimeout(() => (copy.textContent = 'Copy'), 1500);
      });
  });
  actions.append(copy);
  if (dossier.updateEverySeconds > 0) {
    actions.append(
      button('btn', 'Stop updates', () => {
        conn?.reducers
          .cancelDossier({ dossierId: dossier.id })
          .catch(showError);
      })
    );
  } else if (idle) {
    actions.append(
      button('btn', 'Update daily', () => {
        conn?.reducers
          .keepUpdated({
            dossierId: dossier.id,
            everySeconds: UPDATE_EVERY_SECONDS,
          })
          .catch(showError);
      })
    );
  }
  const notes: string[] = [];
  if (dossier.reportedAt) {
    notes.push(`Updated ${timeLabel(dossier.reportedAt)}`);
  }
  if (dossier.updateEverySeconds > 0 && dossier.nextUpdateAt) {
    notes.push(`next update ${timeLabel(dossier.nextUpdateAt)}`);
  }
  if (notes.length > 0) {
    actions.append(element('small', '', notes.join(', ')));
  }
  return actions;
}

function resumedNotice(
  steps: Step[],
  notes: { topic: string; tokens: number }[],
  dossier: { topics: string[]; planTokens: number }
): HTMLElement | undefined {
  const lost = steps.find(row => row.error === STEP_LOST);
  if (!lost) return undefined;
  const kept = steps
    .filter(row => row.id < lost.id && row.status.tag === 'Ok')
    .map(row => row.step);
  const tokens = notes
    .filter(note =>
      kept.includes(`Research #${dossier.topics.indexOf(note.topic) + 1}`)
    )
    .reduce(
      (sum, note) => sum + note.tokens,
      kept.includes('Plan the research') ? dossier.planTokens : 0
    );
  return element(
    'p',
    'notice',
    `Resumed after an interruption. Kept ${kept.length} finished steps and saved ${tokens.toLocaleString()} tokens.`
  );
}

function renderDossier(): void {
  const dossier = [...conn!.db.myDossiers.iter()].find(
    row => row.id === activeId
  );
  $('scroll').hidden = !dossier;
  $('ask').hidden = Boolean(dossier);
  if (!dossier) return;

  const article = $('dossier');
  const run = runOf(dossier);
  const waiting = run?.waitingFor === 'plan-approved';
  const running = isBusy(run);
  if (
    waiting &&
    article.dataset.id === String(dossier.id) &&
    article.contains(document.activeElement) &&
    document.activeElement?.tagName === 'INPUT'
  )
    return;

  const notes = [...conn!.db.myNotes.iter()].filter(
    row => row.dossierId === dossier.id
  );
  const steps = [...conn!.db.mySteps.iter()]
    .filter(row => row.runId === dossier.runId)
    .sort((a, b) => Number(a.id - b.id));
  const roundStart =
    steps.findLast(row => row.step === 'Schedule the next update')?.id ?? 0n;
  const currentRound = steps.filter(row => row.id > roundStart);

  const nodes: (HTMLElement | undefined)[] = [
    element('h1', '', dossier.question),
    resumedNotice(currentRound, notes, dossier),
    run?.error ? element('p', 'error', run.error) : undefined,
  ];
  if (dossier.report) {
    nodes.push(
      citedText(dossier.report, dossier.reportSources),
      sourceList(dossier.reportSources),
      reportActions(dossier, !running)
    );
  } else if (run?.status.tag === 'Cancelled') {
    nodes.push(element('p', '', 'Cancelled.'));
  }
  if (waiting) nodes.push(planEditor(dossier));
  else if (dossier.topics.length > 0)
    nodes.push(
      topicList(dossier.topics, notes, running ? currentRound : undefined)
    );
  if (running) {
    const planning = dossier.topics.length === 0;
    const writing =
      !planning &&
      dossier.topics.every(topic => notes.some(note => note.topic === topic));
    const actions = element('div', 'actions');
    actions.append(
      button('btn danger', 'Cancel', () => {
        conn?.reducers
          .cancelDossier({ dossierId: dossier.id })
          .catch(showError);
      })
    );
    if (planning || (writing && !dossier.report))
      actions.append(
        element(
          'span',
          'working',
          planning ? 'Planning the research' : 'Writing the report'
        )
      );
    nodes.push(actions);
  }
  if (steps.length > 0) {
    const details = element('details', 'steps');
    details.open = openSteps.has(dossier.id);
    details.addEventListener('toggle', () => {
      if (details.open) openSteps.add(dossier.id);
      else openSteps.delete(dossier.id);
    });
    details.append(
      element('summary', '', `${steps.length} steps`),
      stepList(steps)
    );
    nodes.push(details);
  }

  article.replaceChildren(...nodes.filter(node => node !== undefined));
  if (article.dataset.id !== String(dossier.id)) $('scroll').scrollTop = 0;
  article.dataset.id = String(dossier.id);
}

function render(): void {
  if (!conn) return;
  $('workspace').dataset.view = view;
  renderList();
  renderDossier();
}

function setConnected(connected: boolean): void {
  $<HTMLButtonElement>('btn-send').disabled = !connected;
  $('connection').hidden = connected;
}

function connect(config: ServerConfig): void {
  const retry = () => {
    setConnected(false);
    setTimeout(() => connect(config), RECONNECT_MILLIS);
  };
  DbConnection.builder()
    .withUri(config.spacetimeUri)
    .withDatabaseName(config.databaseName)
    .withToken(localStorage.getItem(TOKEN_KEY) ?? undefined)
    .onConnect((current: DbConnection, _identity, token) => {
      localStorage.setItem(TOKEN_KEY, token);
      conn = current;
      setConnected(true);
      current.db.myDossiers.onInsert((_ctx, row) => {
        if (selectNext) {
          selectNext = false;
          activeId = row.id;
          view = 'dossier';
        }
      });
      for (const table of [
        current.db.myDossiers,
        current.db.myNotes,
        current.db.myRuns,
        current.db.mySteps,
      ]) {
        table.onInsert(render);
        table.onUpdate(render);
        table.onDelete(render);
      }
      current
        .subscriptionBuilder()
        .onApplied(render)
        .onError((ctx: ErrorContext) => {
          console.error('subscription error:', ctx.event);
          showError('Subscription failed. Check the server console.');
        })
        .subscribe([
          tables.myDossiers,
          tables.myNotes,
          tables.myRuns,
          tables.mySteps,
        ]);
    })
    .onConnectError(retry)
    .onDisconnect(retry)
    .build();
}

function registerUiHandlers(): void {
  const input = $<HTMLInputElement>('question');
  $('ask').addEventListener('submit', event => {
    event.preventDefault();
    const question = input.value.trim();
    if (!question || !conn) return;
    selectNext = true;
    conn.reducers
      .startDossier({ question })
      .then(() => {
        input.value = '';
      })
      .catch(error => {
        selectNext = false;
        showError(error);
      });
  });
  $('btn-new').addEventListener('click', () => {
    activeId = null;
    view = 'dossier';
    render();
    input.focus();
  });
  $('btn-list').addEventListener('click', () => {
    view = 'list';
    render();
  });
}

async function main(): Promise<void> {
  registerUiHandlers();
  const response = await fetch('/api/config');
  if (!response.ok) throw new Error(`/api/config returned ${response.status}`);
  connect((await response.json()) as ServerConfig);
}

main().catch(showError);
