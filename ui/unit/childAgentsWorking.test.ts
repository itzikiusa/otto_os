// A session is Working while an agent it started is working: one answer for
// the row, its tooltip and every count, in terminals and structured threads.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { asksQuestion, onlyAgentsWork, sessionState } from '../src/lib/status.ts';
import { subagentWord } from '../src/lib/statusWords.ts';
import { runtimeWorks, workingAgents } from '../src/lib/runtimeAgents.ts';
import { agentsChange, NOT_WAITING, replaySessionChanges, recordSessionChange, statusEnds, type SessionUpdates } from '../src/lib/stores/sessionPatch.ts';
import { workspaceActivity } from '../src/shell/workspaceSwitch.ts';
import { workEdge } from '../src/modules/agents/conversation/announce.ts';
import { workState, type WorkRow } from '../src/modules/agents/workEvidence.ts';
import { embedStatus } from '../src/modules/threads/runtime/embedStatus.ts';
import { turnEnd } from '../src/modules/threads/runtime/turnEnd.ts';
import type { RuntimeSession, Session } from '../src/lib/api/types.ts';
import { loadSource } from './sourceHarness.ts';

const task = (kind: string, id = kind) => ({ id, kind, label: id, started_at: '2026-12-22T10:00:00Z' });
const src = (p: string) => readFileSync(new URL(`../src/${p}`, import.meta.url), 'utf8');

test('the row says why it is Working only while its agents keep it so', () => {
  assert.equal(sessionState({ status: 'working' }).hint, 'Working');
  assert.equal(sessionState({ status: 'working', working_agents: 0 }).hint, 'Working');
  const one = sessionState({ status: 'working', working_agents: 1 });
  assert.deepEqual([one.key, one.label, one.hint], ['working', 'Working', 'Working: 1 agent running']);
  assert.equal(sessionState({ status: 'working', working_agents: 2 }).hint, 'Working: 2 agents running');
  assert.equal(sessionState({ status: 'idle', working_agents: 2 }).key, 'idle', 'the status decides');
});

test('a session that waits for its own command says so, takes messages and can ask', () => {
  const waits = { status: 'working', waits_for_command: true };
  assert.deepEqual([sessionState(waits).key, sessionState(waits).hint], ['working', 'Working: its own command is running']);
  assert.equal(sessionState({ ...waits, working_agents: 1 }).hint, 'Working: 1 agent running');
  assert.equal(onlyAgentsWork(waits), true, 'no turn runs');
  assert.equal(onlyAgentsWork({ status: 'working' }), false);
  const asks = { ...waits, waiting: { kind: 'question', text: 'Open it?' } as const };
  assert.equal(sessionState(asks).key, 'needs-you');
  assert.equal(statusEnds('idle').waits_for_command, false);
  assert.equal('waits_for_command' in statusEnds('working'), false);
  // An older daemon says nothing about it.
  assert.deepEqual(agentsChange({ working_agents: 0 }), { working_agents: 0, waits_for_command: false });
  assert.equal(agentsChange({ working_agents: 0, waits_for_command: true }).waits_for_command, true);
});

test('a question or an approval still wins while agents work', () => {
  const waiting = { kind: 'question', text: 'Red or blue?' } as const;
  const asks = { status: 'working', working_agents: 1, waiting };
  assert.equal(sessionState(asks).key, 'needs-you');
  assert.equal(sessionState(asks).hint, 'Asks: Red or blue?');
  assert.equal(asksQuestion(asks), true);
  // A turn of its own answers it, before the row hears that it closed.
  assert.equal(sessionState({ status: 'idle', waiting }, 'working').key, 'working');
  assert.equal(asksQuestion({ status: 'idle', waiting }, 'working'), false);
});

test('a session_agents event sets the count, also on a list that is still loading', () => {
  const row = { id: 's', status: 'working' } as Session;
  const updates: SessionUpdates = new Map();
  recordSessionChange(updates, 's', NOT_WAITING);
  recordSessionChange(updates, 's', agentsChange({ working_agents: 2 }));
  assert.equal(replaySessionChanges([row], updates, () => true)[0].working_agents, 2);
});

test('a background agent works, a background command or timer does not', () => {
  assert.equal(workingAgents(undefined), 0);
  assert.equal(workingAgents([task('command'), task('timer')]), 0);
  assert.equal(workingAgents([task('command'), task('agent', 'a'), task('swarm', 'b')]), 2);
  assert.equal(runtimeWorks({ status: 'working' }), true);
  assert.equal(runtimeWorks({ status: 'starting' }), true);
  assert.equal(runtimeWorks({ status: 'idle' }), false);
  assert.equal(runtimeWorks({ status: 'idle', background_tasks: [task('command')] }), false);
  assert.equal(runtimeWorks({ status: 'idle', background_tasks: [task('agent')] }), true);
  assert.equal(runtimeWorks({ status: 'awaiting_permission', background_tasks: [task('agent')] }), false, 'it needs you');
  assert.equal(runtimeWorks({ status: 'closed', background_tasks: [task('agent')] }), false);
});

test('a structured thread whose agents work is Working and says why', () => {
  const { asThreadSession } = loadSource(new URL('../src/modules/threads/runtime/runtimeThreadStatus.ts', import.meta.url), {}, {}, { relative: true });
  const base = { id: 'A', workspace_id: 'ws', provider: 'claude', title: 'A', status: 'idle', created_at: 'x', last_active_at: 'x', meta: {} };
  const kids = asThreadSession({ ...base, background_tasks: [task('agent', 'a'), task('agent', 'b'), task('command')] });
  assert.equal(kids.status, 'working');
  assert.equal(sessionState(kids).hint, 'Working: 2 agents running');
  const own = asThreadSession({ ...base, status: 'working', background_tasks: [task('agent')] });
  assert.equal(sessionState(own).hint, 'Working', 'its own turn keeps its text');
  assert.equal(asThreadSession({ ...base, background_tasks: [task('command')] }).status, 'running');
});

test('an embedded thread, a PR’s dot and the work log give the same answer', () => {
  const none = { status: 'idle' as const, backgroundTasks: 0, workingAgents: 0, turnRunning: false, pendingRequests: 0 };
  const { prThreadStatus } = loadSource(new URL('../src/modules/git/pr-agent-thread.ts', import.meta.url), {}, {}, { relative: true });
  const row = { kind: 'idle', session: { id: 'a', status: 'idle', meta: {} } } as unknown as WorkRow;
  const answers = (status: string, tasks: ReturnType<typeof task>[]) => {
    const r = { id: 'a', status, background_tasks: tasks } as unknown as RuntimeSession;
    return [
      embedStatus({ ...none, status: r.status, backgroundTasks: tasks.length, workingAgents: workingAgents(tasks) }),
      prThreadStatus(r),
      workState(row, r),
    ];
  };
  assert.deepEqual(answers('idle', [task('command'), task('agent')]), ['working', 'working', 'Active']);
  assert.deepEqual(answers('idle', [task('swarm')]), ['working', 'working', 'Active']);
  assert.deepEqual(answers('idle', [task('command')]), ['background', 'background', 'Background work']);
  assert.deepEqual(answers('awaiting_permission', [task('agent')]), ['needs-you', 'needs-you', 'Waiting']);
  assert.deepEqual(answers('closed', [task('agent')]), ['closed', 'closed', 'Stopped']);
});

test('a thread is said to have finished when its last agent ends, not before', () => {
  const run = { id: 't1', status: 'running' };
  const done = { id: 't1', status: 'completed' };
  let w = turnEnd(null, done, 0);
  assert.deepEqual(w, { watching: null, end: null }, 'a turn nobody saw run');
  w = turnEnd(null, run, 0);
  assert.deepEqual(w, { watching: 't1', end: null });
  assert.deepEqual(turnEnd('t1', done, 2), { watching: 't1', end: null }, 'its agents work on');
  assert.deepEqual(turnEnd('t1', done, 0), { watching: null, end: 'completed' });
  // Its agent's answer starts a turn of its own.
  assert.deepEqual(turnEnd('t1', { id: 't2', status: 'running' }, 0), { watching: 't2', end: null });
  assert.deepEqual(turnEnd('t1', { id: 't1', status: 'failed' }, 2), { watching: null, end: 'failed' });
});

function store(rows: unknown[], failures = 0) {
  let calls = 0;
  const { runtimeWorking } = loadSource(new URL('../src/lib/stores/runtimeWorking.svelte.ts', import.meta.url), {
    '../api/client': { api: { bg: { get: async (path: string) => {
      assert.equal(path, '/runtime-sessions');
      if (calls++ < failures) throw new Error('down');
      return rows;
    } } } },
  }, { setTimeout: (fn: () => void) => { queueMicrotask(fn); return 1; }, clearTimeout() {} }, { relative: true });
  return { runtimeWorking, calls: () => calls };
}
const thread = (id: string, status: string, tasks: unknown[] = []) => ({
  id, status, title: id, provider: 'claude', workspace_id: 'w1', cwd: '/tmp/x', last_active_at: '2026-12-22T10:00:00Z', last_sequence: 5, meta: {}, background_tasks: tasks,
});
const updated = (id: string, sequence: number, status: string, tasks: unknown[] = []) => ({
  type: 'provider_session.updated', session_id: id, sequence, ts: '2026-12-22T10:01:00Z', provider_session: { status, background_tasks: tasks },
});
const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

test('running structured threads are counted from the list, without Threads open', async () => {
  const { runtimeWorking } = store([thread('a', 'working'), thread('b', 'idle', [task('agent')]), thread('c', 'idle', [task('command')]), thread('d', 'awaiting_permission')]);
  await runtimeWorking.load();
  assert.equal(runtimeWorking.list().map((r: { id: string }) => r.id).join(), 'a,b');
  assert.equal(runtimeWorking.count({}), 2);
  assert.equal(runtimeWorking.count({ a: true }), 1, 'a thread that needs you is not counted as working');
});

test('events keep the count: a turn, its agents, a stop, a deleted thread', async () => {
  const { runtimeWorking } = store([thread('a', 'idle')]);
  await runtimeWorking.load();
  const n = () => runtimeWorking.count({});
  runtimeWorking.applyEvent(updated('a', 6, 'running'));
  assert.equal(n(), 1);
  runtimeWorking.applyEvent(updated('a', 7, 'ready', [task('agent')]));
  assert.equal(n(), 1, 'its agent works on');
  runtimeWorking.applyEvent({ type: 'turn.terminal', session_id: 'a', sequence: 8, ts: 'x', status: 'completed' });
  assert.equal(n(), 1, 'the end of a turn says nothing about its agents');
  runtimeWorking.applyEvent(updated('a', 7, 'running'));
  runtimeWorking.applyEvent(updated('a', 9, 'ready'));
  assert.equal(n(), 0);
  runtimeWorking.applyEvent(updated('a', 10, 'waiting', [task('agent')]));
  assert.equal(n(), 0, 'it needs you');
  runtimeWorking.applyEvent(updated('a', 11, 'running'));
  runtimeWorking.applyEvent({ type: 'session.deleted', session_id: 'a', sequence: 12, ts: 'x' });
  assert.equal(n(), 0);
});

test('a thread first seen in an event is read once; an engine thread stays out', async () => {
  const rows = [thread('a', 'idle')];
  const { runtimeWorking, calls } = store(rows);
  await runtimeWorking.load();
  rows.push(thread('new', 'working'));
  runtimeWorking.applyEvent(updated('new', 2, 'running'));
  runtimeWorking.applyEvent(updated('engine', 2, 'running'));
  await settle();
  assert.equal(calls(), 2);
  assert.equal(runtimeWorking.count({}), 1);
  runtimeWorking.applyEvent(updated('engine', 3, 'running'));
  await settle();
  assert.equal(calls(), 2, 'not listed: never asked again');
});

test('a list older than an event does not undo it', async () => {
  const { runtimeWorking } = store([thread('a', 'working')]);
  await runtimeWorking.load();
  runtimeWorking.applyEvent(updated('a', 9, 'ready'));
  await runtimeWorking.load();
  assert.equal(runtimeWorking.count({}), 0);
});

test('every "N working" adds the structured threads', () => {
  assert.match(src('lib/stores/workspace.svelte.ts'), /threadsWorkingCount: number = \$derived\([^\n]*runtimeWorking\.count\(this\.needsYou\)/);
  for (const [file, needle] of [
    ['lib/workingNow.ts', /ws\.threadsWorkingCount/],
    ['shell/StatusBar.svelte', /workingNow\(\)/],
    ['shell/NavNow.svelte', /workingNow\(\)/],
    ['shell/installShell.svelte.ts', /workingNow\(\)/],
    ['modules/home/boxes/SessionsBox.svelte', /workingNow\(\)/],
    ['modules/ide/editor/IdeStatusStrip.svelte', /ws\.threadsWorkingCount/],
    ['modules/home/today.svelte.ts', /runtimeWorking\.list\(/],
    ['shell/NavWorkspace.svelte', /runtimeWorking\.list\(/],
    ['modules/desktop/TrayPage.svelte', /runtimeWorks/],
  ] as const) assert.match(src(file), needle, file);
});

test('a structured thread counts for its workspace', () => {
  const act = workspaceActivity([{ id: 't', workspace_id: 'w1', status: 'working' }], {}, {});
  assert.deepEqual(act.get('w1'), { working: 1, needs: 0 });
});

test('a subagent Otto only sees go quiet is Quiet, not Done', () => {
  assert.equal(subagentWord('idle'), 'Done');
  assert.equal(subagentWord('idle', { quiet: true }), 'Quiet');
  assert.equal(subagentWord('working', { quiet: true }), 'Working');
});

test('the chat says an agent went quiet when it cannot know that it finished', () => {
  const end = (s: { waiting: boolean; source?: 'turns' | 'screen' }) => workEdge(true, false, 'agy', s);
  assert.equal(end({ waiting: false, source: 'screen' }), 'agy went quiet');
  assert.equal(end({ waiting: false, source: 'turns' }), 'agy finished responding');
  assert.equal(end({ waiting: true, source: 'screen' }), 'agy is waiting for you');
  assert.equal(workEdge(true, true, 'agy', { waiting: false }), null, 'its agents work on');
  assert.equal(workEdge(false, true, 'agy', { waiting: false }), 'agy is working');
});
