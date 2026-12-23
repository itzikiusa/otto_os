// The one live fact on a sidebar row (lib/navFact.ts), and what a folded section
// says for the pages inside it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import * as limitsLeft from '../src/lib/limitsLeft.ts';
import * as plural from '../src/lib/plural.ts';
import { loadSource } from './sourceHarness.ts';

const src = (p: string) => new URL(`../src/lib/${p}`, import.meta.url);

function facts(over: Record<string, any> = {}) {
  const ws = { currentId: 'w', needsYouCount: 0, workingCount: 0, threadsNeedsYouCount: 0, threadsWorkingCount: 0, activeWorkflowRuns: [] as object[], ...over.ws };
  const approvals: { workspace_id: string | null }[] = over.approvals ?? [];
  const navBadge = loadSource(src('navBadge.ts'), {
    './stores/factoryNeeds.svelte': { factoryNeeds: { count: over.factory ?? 0 } },
    './stores/workspace.svelte': { ws },
  });
  return loadSource(src('navFact.ts'), {
    './navBadge': navBadge, './limitsLeft': limitsLeft, './plural': plural,
    './stores/agentRunsWorking.svelte': { agentRunsWorking: { count: over.runs ?? 0 } },
    './stores/approvalFeed.svelte': { approvalFeed: { active: approvals, inWorkspace: (id: string) => approvals.filter((a) => !a.workspace_id || a.workspace_id === id) } },
    './stores/git.svelte': { git: { repos: over.repos ?? [], statusById: over.status ?? {} } },
    './stores/planLeft.svelte': { planLeft: { low: over.low ?? null } },
    './stores/workbenchOpenState.svelte': { workbenchOpenState: { openConnIds: over.conns ?? [], sshTabs: over.ssh ?? [] } },
    './stores/workspace.svelte': { ws },
  });
}
const shown = (f: { num: string; word: string; tone: string } | null) => f && [`${f.num} ${f.word}`.trim(), f.tone];

test('nothing to say is no fact', () => {
  const { navFact, foldedFact } = facts();
  for (const id of ['home', 'agents', 'threads', 'git', 'usage', 'mcp', 'connections', 'workflows', 'scheduled-tasks', 'vault']) assert.equal(navFact(id), null, id);
  assert.equal(foldedFact(['agents', 'git']), null);
});

test('each page says its own fact', () => {
  const { navFact } = facts({
    ws: { needsYouCount: 3, threadsWorkingCount: 1 },
    runs: 1, repos: [{ id: 'a' }, { id: 'b' }], status: { a: { behind: 2 }, b: { behind: 1 } },
    conns: ['x'], ssh: ['y'], low: { left: 8, window: 'Weekly' }, approvals: [{ workspace_id: 'other' }],
  });
  assert.deepEqual(shown(navFact('agents')), ['3', 'needs']);
  assert.deepEqual(shown(navFact('threads')), ['1 working', 'working']);
  assert.deepEqual(shown(navFact('scheduled-tasks')), ['1 working', 'working']);
  assert.deepEqual(shown(navFact('git')), ['3 to pull', 'calm']);
  assert.deepEqual(shown(navFact('connections')), ['2 open', 'calm']);
  assert.deepEqual(shown(navFact('usage')), ['8% left', 'needs']);
  assert.deepEqual(shown(navFact('mcp')), ['1', 'needs']);
  assert.equal(navFact('mcp').spoken, ', 1 approval waiting on you');
});

test('Home counts what its list shows, in this workspace only', () => {
  const { navFact } = facts({
    ws: { needsYouCount: 1, threadsNeedsYouCount: 2, activeWorkflowRuns: [{ overview: { state: 'needs_you' } }, { overview: { state: 'running' } }] },
    approvals: [{ workspace_id: 'w' }, { workspace_id: 'other' }],
  });
  assert.equal(navFact('home').count, 5);
});

test('waiting runs say "to approve" only when every one asks for an approval', () => {
  const approval = { waiting_approval: true, overview: { state: 'needs_you' } };
  assert.deepEqual(shown(facts({ ws: { activeWorkflowRuns: [approval] } }).navFact('workflows')), ['1 to approve', 'needs']);
  assert.deepEqual(shown(facts({ ws: { activeWorkflowRuns: [approval, { overview: { state: 'blocked' } }] } }).navFact('workflows')), ['2', 'needs']);
});

test('a folded section adds up what waits, without counting Home twice; else a warning; else what works', () => {
  const busy = { ws: { needsYouCount: 2, threadsNeedsYouCount: 1, workingCount: 4 }, low: { left: 8, window: 'Weekly' } };
  assert.deepEqual(shown(facts(busy).foldedFact(['home', 'agents', 'threads', 'usage'])), ['3', 'needs']);
  assert.deepEqual(shown(facts(busy).foldedFact(['usage'])), ['8% left', 'needs']);
  assert.deepEqual(shown(facts({ ws: { workingCount: 2 }, runs: 1 }).foldedFact(['agents', 'scheduled-tasks'])), ['3 running', 'working']);
  assert.equal(facts({ conns: ['x'] }).foldedFact(['connections']), null, 'an open connection asks for nothing');
});
