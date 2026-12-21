import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import {
  firstFailedRequiredPrompt,
  isRequiredQueuedPrompt,
  pausedQueueSummary,
  planQueueRows,
} from '../src/modules/threads/runtime/queueRows.ts';
import { acknowledgeComposer, snapshotDraft } from '../src/lib/stores/runtimeDraftPersistence.ts';

const runtime = new URL('../src/modules/threads/runtime/', import.meta.url);

function loadPausedQueue() {
  return loadSource(new URL('pausedQueue.svelte.ts', runtime), {}).pausedQueue;
}

test('OT-03.04 planQueueRows pauses downstream dependent prompts when a required queued message fails', () => {
  const queued = [
    { id: 'q1', text: 'Run migration', error: 'database connection refused' },
    { id: 'q2', text: 'Verify schema', error: undefined },
    { id: 'q3', text: 'Deploy worker', error: undefined },
  ];
  const plan = planQueueRows(queued, { running: true, canSteer: true });

  assert.deepEqual(plan.firstFailed, { id: 'q1', index: 1, error: 'database connection refused' });
  assert.equal(plan.pausedCount, 2);
  assert.deepEqual(plan.pausedServerIds, ['q2', 'q3']);

  assert.equal(plan.rows[0].paused, false);
  assert.deepEqual(plan.rows[0].actions, ['retry', 'edit', 'remove']);

  assert.equal(plan.rows[1].paused, true);
  assert.equal(plan.rows[1].statusNote, 'Paused — waiting on failed message #1');
  assert.deepEqual(plan.rows[1].actions, ['resume', 'edit', 'remove'], 'steer must be withheld while paused');

  assert.equal(plan.rows[2].paused, true);
  assert.deepEqual(plan.rows[2].actions, ['resume', 'edit', 'remove']);
  assert.equal(pausedQueueSummary(plan), 'Paused 2 dependent prompts after #1 failed');
});

test('OT-03.04 an independent subagent reply or explicitly optional message does not pause user prompts', () => {
  const wakeText = '[Reply from thread "Scout" (id: child-1)]\n\nDone';
  assert.equal(isRequiredQueuedPrompt({ text: 'Run tests' }), true);
  assert.equal(isRequiredQueuedPrompt({ text: 'Run tests', required: false }), false);
  assert.equal(isRequiredQueuedPrompt({ text: wakeText }), false);

  const queued = [
    { id: 'wake-1', text: wakeText, error: 'temporary hiccup' },
    { id: 'q2', text: 'Continue with release' },
  ];
  assert.equal(firstFailedRequiredPrompt(queued), null);
  const plan = planQueueRows(queued, { running: true, canSteer: true });
  assert.equal(plan.pausedCount, 0);
  assert.equal(plan.rows[1].paused, false);
  assert.deepEqual(plan.rows[1].actions, ['steer', 'edit', 'remove']);
});

test('OT-03.04 explicitly resuming one server prompt releases only that prompt while others stay paused', () => {
  const queued = [
    { id: 'q1', text: 'Step 1', error: 'failed' },
    { id: 'q2', text: 'Step 2' },
    { id: 'q3', text: 'Step 3' },
  ];
  const plan = planQueueRows(queued, { running: true, canSteer: true, resumedIds: new Set(['q2']) });
  assert.equal(plan.rows[1].paused, false);
  assert.deepEqual(plan.rows[1].actions, ['steer', 'edit', 'remove']);
  assert.equal(plan.rows[2].paused, true);
  assert.equal(plan.pausedCount, 1);
});

test('OT-03.04 RuntimeThread.submit parks dependent follow-ups in pausedQueue instead of firing past a failed required prompt', async () => {
  const pausedQueue = loadPausedQueue();
  const promptCalls: unknown[] = [];
  const toastsInfo: { title: string; body?: string }[] = [];
  const draft = {
    text: 'Run post-migration smoke tests',
    images: [],
    context: [],
    freshContext: false,
    pickedMode: 'approval-required',
    model: 'sonnet',
    effort: 'high',
    plan: false,
    flushSave() {},
  };

  const state = componentFunctions(new URL('RuntimeThread.svelte', runtime), ['submit'], {
    draft,
    ownerId: 'sess-1',
    p: {
      lastSequence: 5,
      items: [],
      queued: [{ id: 'q1', text: 'Apply DB migration', attachments: 0, created_at: '2026-12-20T00:00:00Z', error: 'migration failed' }],
    },
    pausedQueue,
    firstFailedRequiredPrompt,
    runtimeThreads: {
      prompt: async (_id: string, body: unknown) => {
        promptCalls.push(body);
        return { sequence: 6 };
      },
    },
    runtimeDrafts: { owns: () => true },
    askTargets: { for: () => [] },
    parseInteractiveSlashInput: () => null,
    assembleComposerMessage: (t: string) => t,
    snapshotDraft,
    acknowledgeComposer,
    blocked: null,
    running: false,
    closed: false,
    needsRevive: false,
    agentChat: null,
    canPickAccess: true,
    toasts: { info: (title: string, body?: string) => toastsInfo.push({ title, body }) },
  });

  state.submit('queue');
  await new Promise((r) => setImmediate(r));

  assert.equal(promptCalls.length, 0, 'dependent follow-up must NOT fire blindly against failed prerequisite');
  assert.equal(draft.text, '', 'composer clears once parked in paused queue');
  const parked = pausedQueue.forSession('sess-1');
  assert.equal(parked.length, 1);
  assert.equal(parked[0].text, 'Run post-migration smoke tests');
  assert.equal(parked[0].pausedBy.id, 'q1');
  assert.equal(parked[0].settings.effort, 'high');
  assert.match(toastsInfo[0]?.title ?? '', /paused/i);
});

test('OT-03.04 RuntimeQueueBar Resume stops on failure and Discard paused clears downstream prompts without deleting prerequisite #1', async () => {
  const pausedQueue = loadPausedQueue();
  pausedQueue.enqueue('sess-1', {
    text: 'Dependent step 3',
    draftText: 'Dependent step 3',
    attachments: [],
    settings: { effort: 'medium' },
    pausedBy: { id: 'q1', index: 1, error: 'step 1 failed' },
  });
  pausedQueue.enqueue('sess-1', {
    text: 'Dependent step 4',
    draftText: 'Dependent step 4',
    attachments: [],
    settings: {},
    pausedBy: { id: 'q1', index: 1, error: 'step 1 failed' },
  });

  const delivered: { id: string; delivery: string }[] = [];
  const unqueued: string[] = [];
  const dispatched: string[] = [];
  const errors: string[] = [];
  const infos: string[] = [];

  const queued = [
    { id: 'q1', text: 'Required step 1', attachments: 0, created_at: '2026-12-20T00:00:00Z', error: 'step 1 failed' },
    { id: 'q2', text: 'Dependent step 2', attachments: 0, created_at: '2026-12-20T00:00:01Z' },
  ];

  const makeBar = (failOnLocalText?: string) => {
    const plan = planQueueRows(queued, {
      running: false,
      canSteer: false,
      resumedIds: pausedQueue.resumedFor('sess-1'),
      localPaused: pausedQueue.forSession('sess-1').map((p: { id: string; text: string; attachments: unknown[]; created_at: string }) => ({
        id: p.id, text: p.text, attachments: p.attachments.length, created_at: p.created_at,
      })),
    });
    return componentFunctions(
      new URL('RuntimeQueueBar.svelte', runtime),
      ['requeueEntry', 'resumeRow', 'resumeAllPaused', 'discardAllPaused'],
      {
        sessionId: 'sess-1',
        queued,
        plan,
        pausedQueue,
        busyIds: new Set<string>(),
        bulkBusy: false,
        plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`,
        toasts: { info: (t: string) => infos.push(t) },
        toastError: (t: string) => errors.push(t),
        runtimeThreads: {
          deliverQueued: async (_sid: string, id: string, delivery: string) => {
            delivered.push({ id, delivery });
            return { sequence: 9, queued_id: id };
          },
          unqueue: async (_sid: string, id: string) => {
            unqueued.push(id);
            return { text: id, attachments: [], settings: {} };
          },
          prompt: async (_sid: string, body: { text: string }) => {
            if (failOnLocalText && body.text === failOnLocalText) throw new Error('dispatch failed');
            dispatched.push(body.text);
            return { sequence: 10 };
          },
        },
      },
    );
  };

  // Resuming all stops cleanly when step 3 fails, leaving step 4 parked and paused
  const bar1 = makeBar('Dependent step 3');
  await bar1.resumeAllPaused();
  assert.deepEqual(delivered, [{ id: 'q2', delivery: 'queue' }]);
  assert.deepEqual(dispatched, []);
  assert.equal(pausedQueue.forSession('sess-1').length, 2, 'step 3 and step 4 stay paused after dispatch error');
  assert.equal(errors.length, 1);

  // Discarding all paused prompts clears server q2 and local steps 3 & 4, leaving failed q1 intact
  const pausedQueue2 = loadPausedQueue();
  pausedQueue2.enqueue('sess-1', {
    text: 'Dependent step 3',
    draftText: 'Dependent step 3',
    attachments: [],
    settings: {},
    pausedBy: { id: 'q1', index: 1, error: 'step 1 failed' },
  });
  const plan2 = planQueueRows(queued, {
    running: false,
    canSteer: false,
    localPaused: pausedQueue2.forSession('sess-1').map((p: { id: string; text: string; attachments: unknown[]; created_at: string }) => ({
      id: p.id, text: p.text, attachments: p.attachments.length, created_at: p.created_at,
    })),
  });
  const bar2 = componentFunctions(
    new URL('RuntimeQueueBar.svelte', runtime),
    ['discardAllPaused'],
    {
      sessionId: 'sess-1',
      plan: plan2,
      pausedQueue: pausedQueue2,
      bulkBusy: false,
      plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`,
      toasts: { info: (t: string) => infos.push(t) },
      toastError: (t: string) => errors.push(t),
      runtimeThreads: {
        unqueue: async (_sid: string, id: string) => {
          unqueued.push(id);
          return { text: id, attachments: [], settings: {} };
        },
      },
    },
  );

  await bar2.discardAllPaused();
  assert.deepEqual(unqueued, ['q2'], 'only paused downstream server prompt q2 is discarded; failed q1 remains');
  assert.equal(pausedQueue2.forSession('sess-1').length, 0);
});

test('OT-03.04 Round 2: independent question (required=false or dependsOn=[]) proceeds while dependent verify stays held, and explicit rebind/unlink retains prompt', async () => {
  // Exact Codex reproduction: create failed, verify pending, question marked required=false.
  const queued = [
    { id: 'create', text: 'Create migration', error: 'migration failed' },
    { id: 'verify', text: 'Verify migration' },
    { id: 'question', text: 'What version of Postgres are we targeting?', required: false },
  ];
  const plan = planQueueRows(queued, { running: true, canSteer: true });

  // ONLY verify is paused; independent question MUST NOT be paused by position!
  assert.deepEqual(plan.pausedIds, ['verify'], 'independent question must proceed while verify alone stays held');
  assert.equal(plan.rows[1].paused, true);
  assert.equal(plan.rows[1].pausedBy?.id, 'create');
  assert.equal(plan.rows[1].canRebindDependency, true);
  assert.equal(plan.rows[1].canRemoveDependency, true);
  assert.equal(plan.rows[2].paused, false);
  assert.equal(plan.rows[2].independent, true);
  assert.deepEqual(plan.rows[2].actions, ['steer', 'edit', 'remove']);

  // Now add another prerequisite `alt` and rebind `verify` from `create` -> `alt` via RuntimeQueueBar!
  const pausedQueue = loadPausedQueue();
  const persistedDeps: Array<{ sid: string; qid: string; deps: readonly string[] }> = [];
  const infos: string[] = [];
  const queuedWithAlt = [
    { id: 'create', text: 'Create migration', attachments: 0, created_at: '2026-12-20T00:00:00Z', error: 'migration failed' },
    { id: 'alt', text: 'Alternative setup', attachments: 0, created_at: '2026-12-20T00:00:01Z', dependsOn: [] as string[] },
    { id: 'verify', text: 'Verify migration', attachments: 0, created_at: '2026-12-20T00:00:02Z', dependsOn: ['create'] },
  ];
  const initialPlan = planQueueRows(queuedWithAlt, { running: false, canSteer: false });
  assert.deepEqual(initialPlan.rows[2].dependsOn, ['create']);
  assert.equal(initialPlan.rows[2].pausedBy?.id, 'create');

  const bar = componentFunctions(
    new URL('RuntimeQueueBar.svelte', runtime),
    ['rebindDependency', 'removeDependency'],
    {
      sessionId: 'sess-rebind',
      pausedQueue,
      busyIds: new Set<string>(),
      setQueueDependencies: async (sid: string, qid: string, deps: readonly string[]) => {
        persistedDeps.push({ sid, qid, deps: Array.from(deps) });
        return { ok: true, sequence: 11 };
      },
      toasts: { info: (t: string) => infos.push(t) },
      toastError() {},
    },
  );

  // Rebind verify -> alt (retains verify, updates daemon + local dependency map).
  await bar.rebindDependency(initialPlan.rows[2], 'alt');
  assert.deepEqual(persistedDeps, [{ sid: 'sess-rebind', qid: 'verify', deps: ['alt'] }]);
  const afterRebind = planQueueRows(queuedWithAlt, {
    running: false,
    canSteer: false,
    dependenciesById: pausedQueue.dependenciesFor('sess-rebind'),
  });
  assert.deepEqual(afterRebind.rows[2].dependsOn, ['alt'], 'verify is now bound to alt while retained');
  assert.equal(afterRebind.rows[2].paused, true, 'verify waits for unfinished prerequisite alt');
  assert.equal(afterRebind.rows[2].pausedBy, null, 'verify is no longer blocked by failed create');

  // Remove dependency on verify -> verify becomes independent and retained in queue.
  await bar.removeDependency(afterRebind.rows[2]);
  assert.deepEqual(persistedDeps[1], { sid: 'sess-rebind', qid: 'verify', deps: [] });
  const afterUnlink = planQueueRows(queuedWithAlt, {
    running: false,
    canSteer: false,
    resumedIds: pausedQueue.resumedFor('sess-rebind'),
    dependenciesById: pausedQueue.dependenciesFor('sess-rebind'),
  });
  assert.equal(afterUnlink.rows[2].paused, false);
  assert.equal(afterUnlink.rows[2].independent, true);
  assert.deepEqual(afterUnlink.rows[2].dependsOn, []);
});

test('OT-03.04 Round 2: independent prompt submitted via RuntimeThread.submit proceeds without parking behind a failed prompt', async () => {
  const pausedQueue = loadPausedQueue();
  const promptCalls: unknown[] = [];
  const draft = {
    text: 'Quick unrelated question?',
    images: [],
    context: [],
    freshContext: false,
    pickedMode: 'approval-required',
    model: 'sonnet',
    effort: null,
    plan: false,
    flushSave() {},
  };

  const state = componentFunctions(new URL('RuntimeThread.svelte', runtime), ['submit', 'send'], {
    draft,
    ownerId: 'sess-indep',
    p: {
      lastSequence: 5,
      items: [],
      queued: [{ id: 'q1', text: 'Apply DB migration', attachments: 0, created_at: '2026-12-20T00:00:00Z', error: 'migration failed' }],
    },
    pausedQueue,
    firstFailedRequiredPrompt,
    isRequiredQueuedPrompt,
    newId: () => 'sub-indep-1',
    runtimeThreads: {
      prompt: async (_id: string, body: unknown) => {
        promptCalls.push(body);
        return { sequence: 6 };
      },
    },
    runtimeDrafts: { owns: () => true },
    askTargets: { for: () => [] },
    parseInteractiveSlashInput: () => null,
    assembleComposerMessage: (t: string) => t,
    snapshotDraft,
    acknowledgeComposer,
    blocked: null,
    running: false,
    closed: false,
    needsRevive: false,
    agentChat: null,
    canPickAccess: true,
    toasts: { info() {} },
  });

  state.submit('queue', { independent: true });
  await new Promise((r) => setImmediate(r));

  assert.equal(pausedQueue.forSession('sess-indep').length, 0, 'independent prompt must not be parked');
  assert.equal(promptCalls.length, 1, 'independent prompt proceeds directly');
  const sentDeps = (promptCalls[0] as { depends_on?: unknown[] }).depends_on;
  assert.ok(Array.isArray(sentDeps), 'explicit depends_on array must be sent');
  assert.equal(sentDeps.length, 0, 'explicit empty depends_on preserves independence across clients');
});
