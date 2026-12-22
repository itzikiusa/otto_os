// The Threads sidebar keeps a personal agent's routine runs and other
// modules' helper threads out of the projects and History (threadOrigins.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { linkedChildren } from '../src/modules/threads/runtime/council.ts';
import { openDescendants } from '../src/modules/threads/threadClosePlan.ts';
import { factoryRunId as runIdOf } from '../src/lib/factoryRuns.ts';
import type { RuntimeSession, Session } from '../src/lib/api/types';

const factoryRunId = (s: { id: string; meta: Record<string, unknown> } | null) => runIdOf(s as Pick<Session, 'id' | 'meta'> | null);

const { threadOrigin, threadParentId, originGroups, EMBEDDED_THREAD_SOURCES } = loadSource(
  new URL('../src/modules/threads/threadOrigins.ts', import.meta.url),
  {},
  {},
  { relative: true },
);

let n = 0;
const row = (meta: Record<string, unknown>, last = `2026-11-12T10:${String(n % 60).padStart(2, '0')}:00Z`) => ({
  id: `t${++n}`,
  title: 'x',
  last_active_at: last,
  archived: false,
  meta,
});

test('an agent’s chat and plain threads are the person’s own; its runs are runs', () => {
  assert.equal(threadOrigin(row({})), 'main');
  assert.equal(threadOrigin(row({ source: 'personal_agent', personal_agent: 'a1', personal_agent_chat: true })), 'main');
  assert.equal(threadOrigin(row({ source: 'personal_agent', personal_agent: 'a1', run_id: 'r1', trigger: 'schedule' })), 'run');
  assert.equal(threadOrigin(row({ source: 'personal_agent', personal_agent: 'a1', delegated_by_agent: 'lead' })), 'run');
});

test('embedded and background sources are helpers (one notion with the session buckets)', () => {
  for (const src of EMBEDDED_THREAD_SOURCES) assert.equal(threadOrigin(row({ source: src })), 'helper');
  assert.equal(threadOrigin(row({ source: 'db_assist' })), 'helper');
  assert.equal(threadOrigin(row({ source: 'review' })), 'helper');
  assert.equal(threadOrigin(row({ source: 'channel' })), 'helper');
});

test('a run’s lead and its agents are Factory’s, one nested group first; the person’s own attached thread stays theirs', () => {
  const lead = row({ surface: 'threads', flow_root: true, run_id: 'run1', read_only: false });
  const attached = row({ surface: 'threads', flow_root: true, run_id: 'run3' });
  const legacyRoot = row({ source: 'thread_flow', run_id: 'run2', root_session_id: null });
  const worker = row({ source: 'thread_flow', surface: 'threads', flow_root: false, run_id: 'run1', root_session_id: lead.id });
  const closed = { ...worker, id: 'closed-worker', archived: true };
  const unlinked = row({ source: 'thread_flow', surface: 'threads', flow_root: false, run_id: 'run1', root_session_id: null });
  for (const s of [lead, legacyRoot, worker, closed, unlinked]) assert.equal(threadOrigin(s), 'factory');
  assert.equal(threadOrigin(attached), 'main');
  const groups = originGroups([attached, row({ source: 'personal_agent', run_id: 'r1' }), lead, legacyRoot, worker, closed, unlinked]);
  assert.deepEqual(Array.from(groups, (g: { key: string }) => g.key), ['factory-runs', 'agent-runs']);
  assert.equal(groups[0].label, 'Factory runs');
  assert.equal(groups[0].nested, true);
  assert.equal(groups[0].items.length, 5);
});

test('a thread names the run it belongs to; a personal agent’s run id is not one', () => {
  assert.equal(factoryRunId(row({ source: 'thread_flow', run_id: 'run1' })), 'run1');
  assert.equal(factoryRunId(row({ flow_root: true, run_id: 'run3' })), 'run3', 'an attached thread too');
  assert.equal(factoryRunId(row({ source: 'personal_agent', run_id: 'r1' })), null);
  assert.equal(factoryRunId(row({})), null);
  assert.equal(factoryRunId(null), null);
});

test('groups: Agent runs first, newest first; helpers by label; main threads left out', () => {
  const old = row({ source: 'personal_agent', run_id: 'r1' }, '2026-11-12T08:00:00Z');
  const fresh = row({ source: 'personal_agent', run_id: 'r2' }, '2026-11-12T09:00:00Z');
  const pr = row({ source: 'pr-agent' });
  const conn = row({ source: 'connection-diagnose' });
  const mine = row({});
  const groups = originGroups([old, mine, pr, fresh, conn, fresh]);
  // Array.from: the loaded module's arrays come from another realm.
  assert.deepEqual(Array.from(groups, (g: { label: string }) => g.label), ['Agent runs', 'Pull requests', 'Connections']);
  assert.deepEqual(Array.from(groups[0].items, (s: { id: string }) => s.id), [fresh.id, old.id]);
  assert.equal(groups[0].key, 'agent-runs');
  assert.equal(groups[1].key, 'helpers-pull-requests');
  assert.ok(groups.every((g: { items: { id: string }[] }) => !g.items.some((s) => s.id === mine.id)));
  assert.equal(originGroups([mine]).length, 0);
});

test('a detached Flow worker still links to its root through metadata', () => {
  const root = row({ source: 'thread_flow', flow_root: true });
  const worker = row({ source: 'thread_flow', root_session_id: root.id });
  const closed = { ...worker, id: 'closed-detached' };
  const session = (entry: ReturnType<typeof row>, status: RuntimeSession['status']): RuntimeSession => ({
    id: entry.id,
    title: entry.title,
    last_active_at: entry.last_active_at,
    meta: entry.meta,
    status,
    parent_id: null,
    workspace_id: 'workspace',
    provider: 'codex',
    cwd: '/tmp/project',
    access_mode: 'approval-required',
    created_by: 'user',
    created_at: entry.last_active_at,
    last_sequence: 0,
    capabilities: { steer: false, images: false, files: false },
  });
  const sessions = [session(root, 'idle'), session(worker, 'idle'), session(closed, 'closed')];
  assert.equal(threadParentId(worker), root.id);
  assert.deepEqual(linkedChildren(sessions, root.id).map((s) => s.id), [worker.id, closed.id]);
  assert.deepEqual(openDescendants(sessions, root.id).map((s) => s.id), [worker.id]);
});
