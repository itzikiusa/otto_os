// Stopping a runtime thread's background work and telling the truth about it
// (review C1–C4, D-06/D-07, F5–F7, K3): what each running row says through a
// stop, the calm "background task running" state, the Ask-another-agent
// effort reset, the timeline's model/effort/access change row, and releasing
// queued attachments once the daemon delivered them.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import { loadSource } from './sourceHarness.ts';
import { withSwarm } from '../src/modules/threads/runtime/swarmTasks.ts';

const hook =
  'export async function resolve(s, c, n) {' +
  "  if (/^\\.{1,2}\\//.test(s) && !/\\.[a-z]+$/i.test(s)) { try { return await n(s + '.ts', c); } catch {} }" +
  '  return n(s, c);' +
  '}';
register('data:text/javascript,' + encodeURIComponent(hook));

const ts = await import('../src/modules/threads/runtime/taskStop.ts');
const aa = await import('../src/modules/threads/runtime/askAgents.ts');
const sc = await import('../src/modules/threads/runtime/settingsChange.ts');
const tl = await import('../src/modules/threads/runtime/timeline.ts');
const at = await import('../src/modules/threads/runtime/agentTasks.ts');
const ct = await import('../src/modules/threads/runtime/childThreads.ts');

class Http extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

test('a stop error: older daemon hides Stop, an ended task is gone, anything else is a reason with Retry', () => {
  assert.deepEqual(ts.stopFailure(new Http(404, 'no such route: /api/v1/runtime-sessions/a/tasks/b/stop')), { unsupported: true });
  assert.deepEqual(ts.stopFailure(new Http(404, 'unknown task b1')), { unsupported: false, state: { phase: 'gone' } });
  assert.deepEqual(ts.stopFailure(new Http(409, 'already ended')), { unsupported: false, state: { phase: 'gone' } });
  assert.deepEqual(ts.stopFailure(new Http(500, 'driver crashed')), { unsupported: false, state: { phase: 'error', error: 'driver crashed' } });
  assert.equal(ts.stopStateOf('native').phase, 'stopping');
  assert.equal(ts.stopStateOf('signal').phase, 'stopping');
  assert.equal(ts.stopStateOf('asked').phase, 'asked');
});

test('a running row: Stop, then Stopping…, Asked, or Couldn’t stop with Retry; nothing on an old daemon', () => {
  assert.deepEqual(ts.rowStop(null, null, false), { canStop: true, busy: false, note: null, failed: false });
  assert.equal(ts.rowStop(null, null, true).canStop, false, 'no dead button on a daemon without the route');
  assert.equal(ts.rowStop(null, { phase: 'stopping' }, false).note, 'Stopping…');
  assert.equal(ts.rowStop({ stopping: true }, null, false).busy, true, 'the daemon’s own stopping flag shows too');
  const asked = ts.rowStop(null, { phase: 'asked' }, false);
  assert.equal(asked.note, 'Asked the agent to stop it');
  assert.equal(asked.canStop, false);
  const failed = ts.rowStop(null, { phase: 'error', error: 'busy' }, false);
  assert.equal(failed.note, 'Couldn’t stop: busy');
  assert.equal(failed.canStop && failed.failed, true, 'Retry shows');
  assert.equal(ts.rowStop({ stop_error: 'timed out' }, { phase: 'stopping' }, false).note, 'Couldn’t stop: timed out');
  assert.equal(ts.rowStop(null, { phase: 'gone' }, false).canStop, false);
});

test('the stop summary says what happened, never a silent no-op', () => {
  assert.deepEqual(ts.stopSummary({ stopping: 2, asked: 0, failed: 0 }), { ok: true, title: 'Stopping 2 background tasks' });
  assert.equal(ts.stopSummary({ stopping: 0, asked: 1, failed: 0, turn: true }).title, 'Stopped the turn · Asked the agent to stop 1 task');
  assert.equal(ts.stopSummary({ stopping: 0, asked: 0, failed: 0 }).title, 'Nothing was running');
  const bad = ts.stopSummary({ stopping: 1, asked: 0, failed: 2 });
  assert.equal(bad.ok, false);
  assert.equal(bad.title, 'Couldn’t stop 2 background tasks');
});

test('an idle thread with background work is its own calm state, not Working', () => {
  const running = { key: 'running', label: 'Running', tone: 'info', hint: 'Running', live: false };
  const st = ts.withBackgroundState(running, 2);
  assert.equal(st.label, 'Background task running');
  assert.equal(st.live, false);
  assert.match(st.hint!, /2 background tasks running/);
  const working = { key: 'working', label: 'Working', tone: 'success', live: true };
  assert.equal(ts.withBackgroundState(working, 2), working, 'a running turn stays Working');
});

test('asThreadSession: idle + background work maps to `running`, a turn to `working`', () => {
  const { asThreadSession } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), harness(async () => []));
  const base = { id: 'A', workspace_id: 'ws', provider: 'claude', title: 'A', status: 'idle', created_at: 'x', last_active_at: 'x', meta: {} };
  const bg = [{ id: 'b1', kind: 'command', label: 'npm run dev', started_at: 'x' }];
  assert.equal(asThreadSession({ ...base, background_tasks: bg }).status, 'running');
  assert.equal(asThreadSession({ ...base, status: 'working', background_tasks: bg }).status, 'working');
  // An agent it started is its work (childAgentsWorking.test.ts).
  assert.equal(asThreadSession({ ...base, background_tasks: [...bg, { ...bg[0], id: 'b2', kind: 'agent' }] }).status, 'working');
  assert.equal(asThreadSession({ ...base, status: 'closed', background_tasks: bg }).status, 'idle');
  // A turn waiting on an approval is in flight, not Idle (A2).
  assert.equal(asThreadSession({ ...base, status: 'awaiting_permission' }).status, 'working');
  assert.equal(asThreadSession(base).status, 'idle');
});

test('asThreadSession preserves delegation links and prefers the actual opener over the runtime group root', () => {
  const { asThreadSession } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), harness(async () => []));
  const row = { id: 'worker', provider: 'codex', parent_id: 'root', meta: { child_of: { id: 'coordinator', by: 'agent' } } };
  assert.equal(asThreadSession(row).meta.parent_session_id, 'coordinator');
  assert.equal(asThreadSession({ ...row, meta: { delegated_by: 'legacy-parent' } }).meta.delegated_by, 'legacy-parent');
});

test('a child whose agents work says so (its Stop stops them); a command is no work', () => {
  const row = (kind: string) => ({ id: 'k', status: 'idle', last_turn_status: 'completed', background_tasks: [{ id: 'b', kind, label: 'x', started_at: 'x' }] }) as never;
  for (const kind of ['command', 'timer']) assert.equal(ct.childState(row(kind), null).tone, 'done', kind);
  assert.equal(ct.childState(row('swarm'), null).tone, 'background');
  const st = ct.childState(row('agent'), null);
  assert.equal(st.tone, 'background');
  assert.equal(st.label, 'Working', 'one vocabulary for subagents');
  assert.equal(ct.rowTone('background'), 'live');
  assert.equal(ct.childState({ id: 'k', status: 'working', background_tasks: [] } as never, null).tone, 'working');
});

test('background rows carry the task id to stop and the daemon’s stop fields', () => {
  const t = at.agentTasks([], [
    { id: 'b1', kind: 'command', label: 'npm run dev', started_at: '2026-11-16T10:00:00Z', stopping: true },
    { id: 'b2', kind: 'command', label: 'tail -f log', started_at: '2026-11-16T10:00:01Z', stop_error: 'busy' },
  ]);
  assert.deepEqual(t.running.map((r) => [r.stopId, r.stopping, r.stopError]), [['b1', true, null], ['b2', false, 'busy']]);
  const sw = withSwarm({ running: [], finished: [] }, [{ name: 'scout', killed: false }], []);
  assert.equal(sw.running[0].stopId, undefined, 'a swarm member has no per-task stop');
});

test('Ask another agent never carries an effort the new provider refuses', () => {
  assert.equal(aa.clampEffort('max', []), null, 'a provider with no levels');
  assert.equal(aa.clampEffort('max', ['minimal', 'low', 'medium', 'high', 'xhigh']), null, 'Codex has no max');
  assert.equal(aa.clampEffort('high', ['low', 'high']), 'high');
  assert.equal(aa.clampEffort(null, ['low']), null);
  assert.match(aa.answerHandoff('Codex', '  Use a queue.  '), /^Codex answered the question I asked it:\n\nUse a queue\.$/);
});

test('a model / effort / access switch (a `selection:` notice) is one quiet timeline row, never a work row too', () => {
  const base = { turn_id: 't1', ordinal: 2, status: 'completed', started_at: '2026-11-16T10:00:00Z', completed_at: null, updated_at: '2026-11-16T10:00:00Z' };
  const change = { ...base, id: 'selection:7', type: 'system_notice', title: 'Model', message: 'Model: opus → sonnet' };
  assert.deepEqual(sc.settingsChangeOf(change), { setting: 'Model', text: 'Model: opus → sonnet', refused: false });
  const refused = sc.settingsChangeOf({ ...base, id: 'selection:8', type: 'system_notice', title: 'Model', message: 'Model: bad was refused — still on sonnet' });
  assert.equal(refused?.refused, true);
  assert.equal(sc.settingsChangeOf({ ...base, id: 'n1', type: 'system_notice', message: 'Background command finished: x' }), null, 'other notices stay notices');
  assert.equal(sc.settingsChangeOf({ ...base, id: 'selection:9', type: 'assistant_message', text: 'x' }), null);
  const rows = tl.timelineRows([change as never, { ...base, id: 'w1', type: 'reasoning', text: 'x', streaming: false } as never]);
  assert.deepEqual(rows.map((r) => r.kind), ['setting', 'work']);
});

function harness(get: (p: string) => Promise<unknown>, post = async (_p: string, _b?: unknown): Promise<unknown> => ({ sequence: 1 })) {
  const drafts: Record<string, { plan: boolean }> = {};
  return {
    '../../../lib/api/client': { api: { get, post, del: async () => undefined } },
    '../../../lib/stores/runtimeDraftRecovery.svelte': { installRuntimeDraftRecovery: () => {} },
    '../../../lib/live': { onLive: () => () => {}, appLive: { onResync: () => () => {} } },
    '../../../lib/router.svelte': { router: {} },
    '../../../lib/stores/runtimeAttention.svelte': { noteRuntimeWaiting: () => {} },
    '../../../lib/stores/uiControl.svelte': { uiControl: { addSource: () => {} } },
    '../threadsStore.svelte': { threads: {} },
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: {
      forget: () => () => {}, peek: (id: string) => drafts[id], for: (id: string) => drafts[id] ??= { plan: false },
    } },
    './childThreads': ct,
    '../../../lib/providers': { isRuntimeProvider: () => true, RUNTIME_PROVIDERS: ['claude'], sessionProviderSlug: (r: { provider: string }) => r.provider },
  };
}

test('queued attachments are released when the daemon delivers the queue, and on delete', async () => {
  const { runtimeThreads } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    harness(async () => [], async (_p, b) => ({ sequence: 1, queued_id: (b as { text: string }).text })),
  );
  runtimeThreads.byId = { A: { id: 'A', status: 'working' }, B: { id: 'B', status: 'working' } };
  const img = [{ name: 'shot.png', mime: 'image/png', data_base64: 'AAAA' }];
  await runtimeThreads.prompt('A', { text: 'q1', images: img });
  await runtimeThreads.prompt('A', { text: 'q2', images: img });
  await runtimeThreads.prompt('B', { text: 'q3', images: img });
  assert.equal(runtimeThreads.queuedDrafts.size, 3);
  // The turn ended and the daemon sent q1: only q2 is still queued on A.
  runtimeThreads.onEvent({ session_id: 'A', sequence: 5, ts: 'now', type: 'queue.updated', queued_prompts: [{ id: 'q2', text: 'q2', attachments: 1, created_at: 'x' }] });
  assert.deepEqual([...runtimeThreads.queuedDrafts.keys()].sort(), ['q2', 'q3']);
  runtimeThreads.onEvent({ session_id: 'A', sequence: 6, ts: 'now', type: 'queue.updated', queued_prompts: [] });
  assert.deepEqual([...runtimeThreads.queuedDrafts.keys()], ['q3'], 'another thread’s queue is untouched');
  await runtimeThreads.remove('B');
  assert.equal(runtimeThreads.queuedDrafts.size, 0);
});

test('a resync re-reads every loaded workspace and the cross-workspace list', async () => {
  const gets: string[] = [];
  const { runtimeThreads } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    harness(async (p) => {
      gets.push(p);
      return p.includes('/workspaces/') ? [{ id: 'A', workspace_id: 'ws', status: 'idle' }] : [];
    }),
  );
  runtimeThreads.byId = { A: { id: 'A', workspace_id: 'ws', status: 'working' } };
  runtimeThreads.loaded = { ws: true };
  await runtimeThreads.resync();
  assert.deepEqual(gets.sort(), ['/runtime-sessions', '/workspaces/ws/runtime-sessions']);
  assert.equal(runtimeThreads.byId.A.status, 'idle', 'a row left "working" by a lost event is corrected');
});

test('interrupt returns the daemon’s answer (interrupted:false is not swallowed)', async () => {
  const { runtimeThreads } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    harness(async () => [], async () => ({ interrupted: false, background_tasks: 2 })),
  );
  assert.deepEqual(await runtimeThreads.interrupt('A'), { interrupted: false, background_tasks: 2 });
});

test('a queued message whose delivery failed shows why, with Send again, Edit and Remove', async () => {
  const qr = await import('../src/modules/threads/runtime/queueRows.ts');
  assert.deepEqual(qr.queuedRow({ error: 'provider refused the image' }, { running: true, canSteer: true }), {
    error: 'Couldn’t send: provider refused the image',
    actions: ['retry', 'edit', 'remove'],
  });
  assert.deepEqual(qr.queuedRow({}, { running: true, canSteer: true }).actions, ['steer', 'edit', 'remove']);
  assert.deepEqual(qr.queuedRow({ error: '  ' }, { running: false, canSteer: true }), { error: null, actions: ['edit', 'remove'] });
  // The composer's words for a refused send.
  assert.match(qr.sendRefusal(413, 'payload too large'), /32 MB send limit/);
  assert.match(qr.sendRefusal(413, 'queue attachments exceed 64 MiB'), /queue is full of attachments/);
  assert.match(qr.sendRefusal(409, 'queue is full (20 messages)'), /20 messages/);
  assert.equal(qr.sendRefusal(409, 'a turn is running'), 'a turn is running');
});

test('a retry keeps the queued attachments cached; steer releases them', async () => {
  const { runtimeThreads } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    harness(async () => [], async (p, b) => (p.endsWith('/prompt') ? { sequence: 1, queued_id: (b as { text: string }).text } : { sequence: 2 })),
  );
  runtimeThreads.byId = { A: { id: 'A', status: 'working' } };
  const img = [{ name: 'shot.png', mime: 'image/png', data_base64: 'AAAA' }];
  await runtimeThreads.prompt('A', { text: 'q1', images: img });
  await runtimeThreads.deliverQueued('A', 'q1', 'queue');
  assert.equal(runtimeThreads.queuedDrafts.has('q1'), true);
  await runtimeThreads.deliverQueued('A', 'q1', 'steer');
  assert.equal(runtimeThreads.queuedDrafts.has('q1'), false);
});

test('a thread started in Plan keeps asking for a plan until the person leaves it (A4)', async () => {
  const posts: { path: string; body: Record<string, unknown> }[] = [];
  const deps = harness(async () => [], async (path, body) => {
      posts.push({ path, body: body as Record<string, unknown> });
      return path.endsWith('/runtime-sessions') ? { id: 'T', status: 'idle', last_sequence: 0 } : { sequence: 1 };
  });
  const { runtimeThreads } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), deps);
  await runtimeThreads.start('ws', { provider: 'codex', cwd: null, title: 'T', model: null, plan: true, prompt: 'look around' });
  await runtimeThreads.prompt('T', { text: 'and now?' });
  const prompts = posts.filter((p) => p.path.endsWith('/prompt'));
  assert.deepEqual(prompts.map((p) => p.body.plan), [true, true], 'the second prompt is still a plan');
  deps['../../../lib/stores/runtimeDrafts.svelte'].runtimeDrafts.for('T').plan = false;
  await runtimeThreads.prompt('T', { text: 'go' });
  assert.equal(posts.at(-1)!.body.plan, undefined, 'leaving Plan stops asking for one');
});

test('resync keeps watched workflow families (root + children + grandchildren) and refreshes their peers', async () => {
  const gets: string[] = [];
  const root = { id: 'wf-root', workspace_id: 'ws', status: 'working', title: 'Step', meta: { source: 'workflow' }, last_active_at: '2026-11-26T10:00:00Z' };
  const kid = { id: 'wf-kid', workspace_id: 'ws', parent_id: 'wf-root', status: 'working', title: 'Sub', meta: { source: 'workflow', child_of: { id: 'wf-root', by: 'agent' } }, last_active_at: '2026-11-26T10:01:00Z' };
  const grand = { id: 'wf-grand', workspace_id: 'ws', parent_id: 'wf-root', status: 'working', title: 'Grand', meta: { source: 'workflow', child_of: { id: 'wf-kid', by: 'agent' } }, last_active_at: '2026-11-26T10:02:00Z' };
  const updatedKid = { ...kid, status: 'idle', last_turn_status: 'completed' };
  const { runtimeThreads } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    harness(async (p) => {
      gets.push(p);
      if (p === '/workspaces/ws/runtime-sessions' || p === '/runtime-sessions') return [];
      if (p === '/runtime-sessions/wf-root') return root;
      if (p === '/runtime-sessions/wf-root/peers') return [{ id: 'wf-kid' }, { id: 'wf-grand' }];
      if (p === '/runtime-sessions/wf-kid') return updatedKid;
      if (p === '/runtime-sessions/wf-grand') return grand;
      return [];
    }),
  );
  runtimeThreads.byId = { 'wf-root': root, 'wf-kid': kid, 'wf-grand': grand };
  runtimeThreads.loaded = { ws: true };
  const stopWatching = runtimeThreads.watchGroup('wf-root');
  await runtimeThreads.resync();
  assert.ok(runtimeThreads.byId['wf-root'], 'watched engine root survives workspace reload');
  assert.ok(runtimeThreads.byId['wf-kid'], 'watched engine child survives workspace reload');
  assert.ok(runtimeThreads.byId['wf-grand'], 'watched engine grandchild survives workspace reload');
  assert.equal(runtimeThreads.byId['wf-kid'].status, 'idle', 'resync refreshes engine peer status');
  assert.ok(gets.includes('/runtime-sessions/wf-root/peers'), 'resync re-reads watched family peers');
  assert.equal(runtimeThreads.live(false).length, 0, 'engine rows stay hidden from Threads lists');
  stopWatching();
  await runtimeThreads.load('ws');
  assert.equal(runtimeThreads.byId['wf-root'], undefined, 'unwatched engine rows clear on next workspace reload');
  assert.equal(runtimeThreads.byId['wf-kid'], undefined);
  assert.equal(runtimeThreads.byId['wf-grand'], undefined);
});

test('a failed loadLinked does not cache completion and retries cleanly', async () => {
  let calls = 0;
  const { runtimeThreads } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    harness(async (p) => {
      if (p === '/runtime-sessions/wf-root/peers') {
        calls++;
        if (calls === 1) throw new Error('temporary network blip');
        return [{ id: 'wf-kid' }];
      }
      if (p === '/runtime-sessions/wf-kid') return { id: 'wf-kid', workspace_id: 'ws', status: 'working', title: 'Sub', meta: { source: 'workflow' }, last_active_at: '2026-11-26T10:01:00Z' };
      return [];
    }),
  );
  await assert.rejects(runtimeThreads.loadLinked('wf-root', 60_000), /temporary network blip/);
  await runtimeThreads.loadLinked('wf-root', 60_000);
  assert.equal(calls, 2, 'retry after failure is not suppressed by ms throttle');
  await runtimeThreads.loadLinked('wf-root', 60_000);
  assert.equal(calls, 2, 'successful read respects ms throttle');
});

test('resync refreshes cached workflow children omitted from open peers (keeps closed, clears 404)', async () => {
  const root = { id: 'wf-root', workspace_id: 'ws', status: 'working', title: 'Step', meta: { source: 'workflow' }, last_active_at: '2026-11-26T10:00:00Z' };
  const closedKid = { id: 'wf-closed', workspace_id: 'ws', parent_id: 'wf-root', status: 'working', title: 'Closed sub', meta: { source: 'workflow', child_of: { id: 'wf-root', by: 'agent' } }, last_active_at: '2026-11-26T10:01:00Z' };
  const deletedKid = { id: 'wf-gone', workspace_id: 'ws', parent_id: 'wf-root', status: 'working', title: 'Deleted sub', meta: { source: 'workflow', child_of: { id: 'wf-root', by: 'agent' } }, last_active_at: '2026-11-26T10:02:00Z' };
  const notFound = Object.assign(new Error('not found'), { status: 404 });
  const { runtimeThreads } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    harness(async (p) => {
      if (p === '/workspaces/ws/runtime-sessions' || p === '/runtime-sessions') return [];
      if (p === '/runtime-sessions/wf-root') return root;
      // Daemon omits closed/deleted children from open `/peers`.
      if (p === '/runtime-sessions/wf-root/peers') return [];
      if (p === '/runtime-sessions/wf-closed') return { ...closedKid, status: 'closed', last_turn_status: 'completed' };
      if (p === '/runtime-sessions/wf-gone') throw notFound;
      return [];
    }),
  );
  runtimeThreads.byId = { 'wf-root': root, 'wf-closed': closedKid, 'wf-gone': deletedKid };
  runtimeThreads.loaded = { ws: true };
  const stop = runtimeThreads.watchGroup('wf-root');
  await runtimeThreads.resync();
  assert.equal(runtimeThreads.byId['wf-closed']?.status, 'closed', 'closed child omitted from peers is refreshed by ID and kept');
  assert.equal(runtimeThreads.byId['wf-gone'], undefined, 'confirmed 404 deletion is pruned from cache');
  stop();
});

test('Edit on a second device restores the queued overrides and the original Unicode attachment name', async () => {
  const payload = {
    text: 'בדיקה 👩🏽‍💻', images: [{ name: 'نتيجة 🇮🇱.png', mime: 'image/png', data_base64: 'AAAA' }],
    model: 'astra', effort: 'persistent', plan: false, access_mode: 'approval-required',
  };
  const { runtimeThreads } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), {
    ...harness(async () => []), '../../../lib/api/client': { api: { del: async () => ({ ok: true, ...payload }) } },
  });
  const popped = await runtimeThreads.unqueue('A', 'q1');
  assert.equal(popped.text, payload.text);
  assert.equal(popped.attachments[0].name, payload.images[0].name);
  assert.deepEqual({ ...popped.settings }, { model: 'astra', effort: 'persistent', access_mode: 'approval-required', plan: false });
});

test('an unsuccessful steer keeps the cached payload for Edit with an older daemon', async () => {
  const { runtimeThreads } = loadSource(
    new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url),
    harness(async () => [], async (p) => {
      if (p.endsWith('/prompt')) return { sequence: 1, queued_id: 'q1' };
      throw new Error('offline');
    }),
  );
  await runtimeThreads.prompt('A', {
    text: 'queued', images: [{ name: 'sample.png', mime: 'image/png', data_base64: 'AAAA' }],
    model: '', effort: '', plan: true,
  });
  await assert.rejects(runtimeThreads.deliverQueued('A', 'q1', 'steer'), /offline/);
  const popped = await runtimeThreads.unqueue('A', 'q1');
  assert.deepEqual({ ...popped.settings }, { model: '', effort: '', plan: true });
  assert.equal(popped.attachments[0]?.name, 'sample.png');
});

test('a prompt and an Edit finishing after a connection change cannot populate the same thread id', async () => {
  const identity = { epoch: 1, peek: () => undefined };
  const { runtimeThreads } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreads.svelte.ts', import.meta.url), {
    ...harness(async () => []),
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: identity },
    '../../../lib/api/client': { api: {
      post: async () => ({ sequence: 2, queued_id: 'q2' }),
      del: async () => ({ ok: true, text: 'prior connection', plan: true }),
    } },
  });
  const sent = runtimeThreads.prompt('A', { text: 'prior connection', effort: 'high' });
  const edited = runtimeThreads.unqueue('A', 'q1');
  identity.epoch++;
  await assert.rejects(edited, /active account changed/);
  await sent;
  assert.equal(runtimeThreads.queuedDrafts.size, 0);
});

test('queued uploads share one budget and Edit restores evicted content from the daemon', async () => {
  const { rememberQueuedDraft, restoreQueuedDraft } = await import('../src/modules/threads/runtime/queuedDrafts.ts');
  const cache = new Map();
  const image = { name: 'one.png', mime: 'image/png', data_base64: 'A'.repeat(13 * 1024 * 1024) };
  rememberQueuedDraft(cache, 'A', 'q1', { text: 'one', images: [image], effort: '', plan: true });
  rememberQueuedDraft(cache, 'B', 'q2', { text: 'two', images: [{ ...image, name: 'two.png' }] });
  assert.equal(cache.get('q1').attachments.length, 0);
  assert.equal(cache.get('q2').attachments[0].name, 'two.png');
  const popped = restoreQueuedDraft('A', { ok: true, text: 'one', images: [image] }, cache.get('q1'));
  assert.equal(popped.attachments[0].name, 'one.png');
  assert.deepEqual(popped.settings, { effort: '', plan: true });
  assert.deepEqual(restoreQueuedDraft('C', undefined, cache.get('q2')).attachments, []);
});
