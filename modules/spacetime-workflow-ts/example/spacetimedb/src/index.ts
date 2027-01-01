import {
  schema,
  SenderError,
  t,
  table,
  type InferSchema,
  type ProcedureCtx,
  type ReducerCtx,
} from 'spacetimedb/server';
import { Timestamp } from 'spacetimedb';
import { callChat, openRouterProvider } from '@spacetimedb/agents';
import { client } from '@spacetimedb/workflow';

const MODEL = 'openai/gpt-4o-mini';
const MAX_QUESTION_LENGTH = 300;
const PLANNED_TOPICS = 4;
const MAX_TOPICS = 8;
const MAX_TOPIC_LENGTH = 80;
const SOURCES_PER_TOPIC = 3;
const MIN_UPDATE_SECONDS = 60;
const MAX_UPDATE_SECONDS = 7 * 24 * 60 * 60;

const workflows = client();
const planApproved = workflows.defineEvent(
  'plan-approved',
  (value): value is string[] =>
    Array.isArray(value) && value.every(topic => typeof topic === 'string')
);

const source = t.object('Source', { title: t.string(), url: t.string() });

const dossier = table(
  { name: 'dossier', public: false },
  {
    id: t.u64().primaryKey().autoInc(),
    owner: t.identity().index(),
    runId: t.u64(),
    question: t.string(),
    topics: t.array(t.string()),
    planTokens: t.u32(),
    report: t.option(t.string()),
    reportSources: t.array(source),
    reportedAt: t.option(t.timestamp()),
    /** 0 when the dossier is not kept up to date. */
    updateEverySeconds: t.u32(),
    nextUpdateAt: t.option(t.timestamp()),
  }
);

const topicNote = table(
  { name: 'topic_note', public: false },
  {
    id: t.u64().primaryKey().autoInc(),
    key: t.string().unique(),
    dossierId: t.u64().index(),
    owner: t.identity().index(),
    topic: t.string(),
    summary: t.option(t.string()),
    sources: t.array(source),
    tokens: t.u32(),
  }
);

const spacetimedb = schema(
  { ...workflows.tables, dossier, topicNote },
  { env: { OPENROUTER_API_KEY: t.string().optional() } }
);
export default spacetimedb;

type Schema = InferSchema<typeof spacetimedb>;
type Ctx = ProcedureCtx<Schema>;

interface Source {
  title: string;
  url: string;
  extract: string;
}

interface ModelReply {
  text: string;
  tokens: number;
}

function callModel(ctx: Ctx, system: string, prompt: string): ModelReply {
  const key = ctx.env.OPENROUTER_API_KEY;
  if (!key) {
    throw new SenderError('Set OPENROUTER_API_KEY in .env and restart the app');
  }
  const result = callChat(ctx.http, openRouterProvider, {
    apiKey: key,
    model: MODEL,
    system,
    messages: [{ role: 'user', content: prompt }],
    maxTokens: 800,
  });
  if (!result.ok) throw new Error(`Model request failed: ${result.error.kind}`);
  const text = result.response.text?.trim();
  if (!text) throw new Error('The model returned no text');
  return {
    text,
    tokens: result.response.usage.totalTokens,
  };
}

function planTopics(ctx: Ctx, question: string) {
  const reply = callModel(
    ctx,
    `Plan research for a question. Choose 2 to ${PLANNED_TOPICS} distinct angles that do not overlap. Reply with only a JSON array of short Wikipedia search phrases, one per angle.`,
    question
  );
  const topics = JSON.parse(reply.text.replace(/```(json)?/g, '')) as string[];
  return {
    topics: topics.map(String).slice(0, PLANNED_TOPICS),
    tokens: reply.tokens,
  };
}

function searchWikipedia(ctx: Ctx, topic: string): Source[] {
  const url =
    'https://en.wikipedia.org/w/api.php?action=query&format=json&formatversion=2' +
    `&generator=search&gsrlimit=${SOURCES_PER_TOPIC}&gsrsearch=${encodeURIComponent(topic)}` +
    `&prop=extracts%7Cinfo&exintro=1&explaintext=1&exlimit=${SOURCES_PER_TOPIC}` +
    '&exchars=1200&inprop=url';
  const response = ctx.http.fetch(url, {
    // Wikimedia asks API clients to identify themselves.
    headers: {
      'User-Agent': 'SpacetimeDB-Dossier-Example/0.1 (https://spacetimedb.com)',
    },
  });
  if (response.status !== 200) {
    throw new Error(`Wikipedia returned ${response.status}`);
  }
  const { query, error } = JSON.parse(response.text()) as {
    query?: {
      pages: { title: string; fullurl: string; extract?: string }[];
    };
    error?: { code: string };
  };
  // Rate limits come back as 200. Throwing retries the topic.
  if (error) throw new Error(`Wikipedia returned ${error.code}`);
  return (query?.pages ?? []).map(page => ({
    title: page.title,
    url: page.fullurl,
    extract: page.extract ?? '',
  }));
}

function summarize(
  ctx: Ctx,
  question: string,
  topic: string,
  otherTopics: string[],
  sources: Source[]
): ModelReply {
  return callModel(
    ctx,
    `Summarize what these sources say about this topic that helps answer the question, in under 100 words. Use only the sources. Leave out background, which other notes cover: ${otherTopics.join(', ')}.`,
    `Question: ${question}\nTopic: ${topic}\n\n${sources
      .map(item => `${item.title}: ${item.extract}`)
      .join('\n\n')}`
  );
}

interface Note {
  topic: string;
  summary: string;
  sources: { title: string; url: string }[];
}

function writeReport(
  ctx: Ctx,
  question: string,
  notes: Note[],
  cited: { title: string; url: string }[]
): ModelReply {
  const number = (url: string) => cited.findIndex(s => s.url === url) + 1;
  return callModel(
    ctx,
    'Answer the question in a short plain-text report of up to four paragraphs, using only these notes. After each claim, cite the notes it came from by their source numbers, like [2] or [1][3]. Say what the notes could not answer. Do not use markdown.',
    `Question: ${question}\n\n${notes
      .map(
        note =>
          `${note.topic} (sources ${note.sources
            .map(s => `[${number(s.url)}]`)
            .join('')}): ${note.summary}`
      )
      .join('\n\n')}`
  );
}

export const workflowRunAttempt = workflows.workflowProcedure(spacetimedb);

const research = workflows.define(
  spacetimedb,
  'research',
  {
    args: t.object('ResearchArgs', {
      dossierId: t.u64(),
      question: t.string(),
      /** 0 for a new dossier. */
      everySeconds: t.u32(),
    }),
    retry: { maxAttempts: 3, backoffSeconds: 5 },
    stepTimeoutSeconds: 30,
  },
  (step, { dossierId, question, everySeconds }) => {
    const researchAndReport = (topics: string[]) => {
      const researched = step.runParallel(
        'Research',
        topics,
        (ctx, topic, { runId }) => {
          const found = searchWikipedia(ctx, topic);
          const sources = found.map(({ title, url }) => ({ title, url }));
          const note =
            found.length === 0
              ? undefined
              : summarize(
                  ctx,
                  question,
                  topic,
                  topics.filter(other => other !== topic),
                  found
                );
          // Shows this note while other topics are still running.
          ctx.withTx(tx => {
            const dossier = tx.db.dossier.id.find(dossierId);
            if (
              dossier?.runId !== runId ||
              tx.db.workflowRun.id.find(runId)?.status.tag !== 'Waiting'
            )
              return;
            const { owner } = dossier;
            const key = `${dossierId}:${topic}`;
            const row = {
              id: 0n,
              key,
              dossierId,
              owner,
              topic,
              summary: note?.text,
              sources,
              tokens: note?.tokens ?? 0,
            };
            const saved = tx.db.topicNote.key.find(key);
            if (saved) tx.db.topicNote.id.update({ ...row, id: saved.id });
            else tx.db.topicNote.insert(row);
          });
          return { summary: note?.text, sources, tokens: note?.tokens ?? 0 };
        }
      );
      const notes: Note[] = topics.flatMap((topic, i) => {
        const result = researched[i];
        if (!result.ok || !result.value.summary) return [];
        const { summary, sources } = result.value;
        return [{ topic, summary, sources }];
      });
      if (notes.length === 0) {
        throw new Error('Could not find any sources for this question');
      }
      const cited = notes
        .flatMap(note => note.sources)
        .filter((s, i, all) => all.findIndex(o => o.url === s.url) === i);

      const report = step.run('Write the report', ctx =>
        writeReport(ctx, question, notes, cited)
      );
      step.tx('Publish', ctx => {
        const row = ctx.db.dossier.id.find(dossierId)!;
        ctx.db.dossier.id.update({
          ...row,
          report: report.text,
          reportSources: cited,
          reportedAt: ctx.timestamp,
        });
        topics.forEach((topic, i) => {
          const saved = ctx.db.topicNote.key.find(`${dossierId}:${topic}`);
          if (!saved) return;
          const result = researched[i];
          // A late attempt can overwrite the note of the one that counted.
          if (result.ok) {
            const { summary, sources, tokens } = result.value;
            ctx.db.topicNote.id.update({ ...saved, summary, sources, tokens });
          } else ctx.db.topicNote.id.delete(saved.id);
        });
      });
    };

    if (everySeconds > 0) {
      const topics = step.tx(
        'Read the plan',
        ctx => ctx.db.dossier.id.find(dossierId)!.topics
      );
      for (;;) {
        step.tx('Schedule the next update', ctx => {
          const row = ctx.db.dossier.id.find(dossierId)!;
          ctx.db.dossier.id.update({
            ...row,
            nextUpdateAt: new Timestamp(
              ctx.timestamp.microsSinceUnixEpoch +
                BigInt(everySeconds) * 1_000_000n
            ),
          });
        });
        step.sleep(everySeconds);
        researchAndReport(topics);
      }
    }

    const plan = step.run('Plan the research', ctx =>
      planTopics(ctx, question)
    );
    step.tx('Save the plan', ctx => {
      const row = ctx.db.dossier.id.find(dossierId)!;
      ctx.db.dossier.id.update({
        ...row,
        topics: plan.topics,
        planTokens: plan.tokens,
      });
    });
    researchAndReport(step.waitForEvent(planApproved));
  },
  (ctx, { runId, args, status }) => {
    if (!args.everySeconds || status !== 'Failed') return;
    const row = ctx.db.dossier.id.find(args.dossierId);
    if (row?.runId === runId) {
      ctx.db.dossier.id.update({
        ...row,
        updateEverySeconds: 0,
        nextUpdateAt: undefined,
      });
    }
  }
);

export const init = spacetimedb.init(ctx => {
  workflows.install(ctx);
});

export const startDossier = spacetimedb.reducer(
  { question: t.string() },
  (ctx, { question }) => {
    const trimmed = question.trim();
    if (trimmed.length === 0 || trimmed.length > MAX_QUESTION_LENGTH) {
      throw new SenderError(
        `Ask a question of up to ${MAX_QUESTION_LENGTH} characters`
      );
    }
    const row = ctx.db.dossier.insert({
      id: 0n,
      owner: ctx.sender,
      runId: 0n,
      question: trimmed,
      topics: [],
      planTokens: 0,
      report: undefined,
      reportSources: [],
      reportedAt: undefined,
      updateEverySeconds: 0,
      nextUpdateAt: undefined,
    });
    const runId = workflows.start(ctx, research, {
      dossierId: row.id,
      question: trimmed,
      everySeconds: 0,
    });
    ctx.db.dossier.id.update({ ...row, runId });
  }
);

function requireOwnedDossier(ctx: ReducerCtx<Schema>, id: bigint) {
  const row = ctx.db.dossier.id.find(id);
  if (!row || !ctx.sender.isEqual(row.owner)) {
    throw new SenderError('Dossier not found');
  }
  return row;
}

export const approvePlan = spacetimedb.reducer(
  { dossierId: t.u64(), topics: t.array(t.string()) },
  (ctx, { dossierId, topics }) => {
    const row = requireOwnedDossier(ctx, dossierId);
    if (
      ctx.db.workflowRun.id.find(row.runId)?.waitingFor !== planApproved.name
    ) {
      throw new SenderError('This plan is no longer waiting for approval');
    }
    const plan = [
      ...new Set(topics.map(topic => topic.trim()).filter(Boolean)),
    ];
    if (
      plan.length === 0 ||
      plan.length > MAX_TOPICS ||
      plan.some(topic => topic.length > MAX_TOPIC_LENGTH)
    ) {
      throw new SenderError(
        `A plan needs 1 to ${MAX_TOPICS} topics of up to ${MAX_TOPIC_LENGTH} characters`
      );
    }
    ctx.db.dossier.id.update({ ...row, topics: plan });
    workflows.sendEvent(ctx, row.runId, planApproved, plan);
  }
);

export const cancelDossier = spacetimedb.reducer(
  { dossierId: t.u64() },
  (ctx, { dossierId }) => {
    const row = requireOwnedDossier(ctx, dossierId);
    workflows.cancel(ctx, row.runId);
    ctx.db.dossier.id.update({
      ...row,
      updateEverySeconds: 0,
      nextUpdateAt: undefined,
    });
  }
);

export const keepUpdated = spacetimedb.reducer(
  { dossierId: t.u64(), everySeconds: t.u32() },
  (ctx, { dossierId, everySeconds }) => {
    const row = requireOwnedDossier(ctx, dossierId);
    if (
      everySeconds < MIN_UPDATE_SECONDS ||
      everySeconds > MAX_UPDATE_SECONDS
    ) {
      throw new SenderError('Updates can run from every minute to every week');
    }
    const status = ctx.db.workflowRun.id.find(row.runId)?.status.tag;
    const active = status === 'Running' || status === 'Waiting';
    if (!row.report || (active && row.updateEverySeconds === 0)) {
      throw new SenderError(
        'Wait for the first report before scheduling updates'
      );
    }
    if (active) workflows.cancel(ctx, row.runId);
    const runId = workflows.start(ctx, research, {
      dossierId,
      question: row.question,
      everySeconds,
    });
    ctx.db.dossier.id.update({
      ...row,
      runId,
      updateEverySeconds: everySeconds,
    });
  }
);

export const myDossiers = spacetimedb.view(
  { name: 'my_dossiers', public: true },
  t.array(dossier.rowType),
  ctx => [...ctx.db.dossier.owner.filter(ctx.sender)]
);

export const myNotes = spacetimedb.view(
  { name: 'my_notes', public: true },
  t.array(topicNote.rowType),
  ctx => [...ctx.db.topicNote.owner.filter(ctx.sender)]
);

export const myRuns = spacetimedb.view(
  { name: 'my_runs', public: true },
  t.array(workflows.tables.workflowRun.rowType),
  ctx => [...ctx.db.workflowRun.startedBy.filter(ctx.sender)]
);

export const mySteps = spacetimedb.view(
  { name: 'my_steps', public: true },
  t.array(workflows.tables.workflowHistory.rowType),
  ctx => {
    const runs = new Set(
      [...ctx.db.workflowRun.startedBy.filter(ctx.sender)].map(run => run.id)
    );
    return [...ctx.db.workflowHistory.iter()].filter(row =>
      runs.has(row.runId)
    );
  }
);
