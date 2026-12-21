// The "Agents N" badge counts exactly the green rows the Agents section
// renders (review D-02: badge 1 next to three green dots).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  beginWorkingReveal,
  bucketSessions,
  hasPausedFilter,
  hiddenWorkingCount,
  showWorkingMenuLabel,
  visibleWorkingCount,
  visibleWorkingSessions,
} from '../src/lib/stores/sessionBuckets.ts';
import {
  pausedFilterDescription,
  workingRevealRowMenuItems,
  workingRevealSortMenuItems,
} from '../src/modules/agents/workingRevealMenu.ts';
import type { Session } from '../src/lib/api/types.ts';
import { componentFunctions } from './componentFunctions.ts';

let n = 0;
function mk(p: Partial<Session>): Session {
  n++;
  return {
    id: `s${n}`,
    workspace_id: 'w1',
    kind: 'agent',
    provider: 'claude',
    title: `t${n}`,
    status: 'idle',
    cwd: '/tmp',
    provider_session_id: null,
    connection_id: null,
    created_by: 'u',
    created_at: '2026-11-16T00:00:00Z',
    last_active_at: '2026-11-16T00:00:00Z',
    archived: false,
    meta: {},
    ...p,
  } as Session;
}

test('other-workspace rows count while the all-workspaces view lists them', () => {
  const here = mk({ status: 'working' });
  const otherA = mk({ workspace_id: 'w2', status: 'idle' });
  const otherB = mk({ workspace_id: 'w3', status: 'idle' });
  const b = bucketSessions([here]);
  const statusMap = { [otherA.id]: 'working', [otherB.id]: 'working' };
  const listed = [b.plainAgent, b.scratch, [otherA], [otherB]];
  assert.equal(visibleWorkingCount(listed, statusMap, {}), 3, 'three green rows, badge 3');
  // Toggle off: those rows are not rendered, so they are not counted.
  assert.equal(visibleWorkingCount([b.plainAgent, b.scratch], statusMap, {}), 1);
});

test('connection terminals and background sessions never count', () => {
  const ssh = mk({ kind: 'connection', status: 'working' });
  const review = mk({ status: 'working', meta: { source: 'review' } });
  const agent = mk({ status: 'idle' });
  const b = bucketSessions([ssh, review, agent]);
  assert.equal(b.foregroundActive.includes(ssh), true, 'the old badge scope held it');
  assert.equal(visibleWorkingCount([b.plainAgent, b.scratch], {}, {}), 0);
});

test('the live status wins over the row, and a needs-you dot is not green', () => {
  const a = mk({ status: 'working' });
  const b = mk({ status: 'idle' });
  const c = mk({ status: 'idle' });
  const statusMap = { [a.id]: 'idle', [b.id]: 'working', [c.id]: 'working' };
  assert.equal(visibleWorkingCount([[a, b, c]], statusMap, { [c.id]: true }), 1);
});

test('the scratch group counts and a row listed twice counts once', () => {
  const s = mk({ workspace_id: 'scratch', status: 'working' });
  const b = bucketSessions([s]);
  assert.deepEqual(b.scratch, [s]);
  assert.equal(visibleWorkingCount([b.plainAgent, b.scratch, [s]], {}, {}), 1);
});

test('the store badge uses the same scoped sessions as the inbox', () => {
  const src = readFileSync(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), 'utf8');
  const decl = src.slice(src.indexOf('workingCount: number'), src.indexOf('needsYouCount: number'));
  assert.match(decl, /visibleWorkingCount\(\[this\.buckets\.plainAgent, this\.buckets\.scratch/);
  assert.match(decl, /this\.multiWorkspaceScope \? this\.otherAgentSessions/);
  assert.doesNotMatch(decl, /foregroundActive/);
});

test('OT-05.27: two working agents with one hidden by a filter compute exact sessions, label, and preserve/restore filter', () => {
  const alpha = mk({ title: 'Alpha API', status: 'working' });
  const beta = mk({ title: 'Beta Billing', status: 'working' });
  const waiting = mk({ title: 'Gamma Waiting', status: 'working' });
  const idle = mk({ title: 'Delta Idle', status: 'idle' });
  const b = bucketSessions([alpha, beta, waiting, idle]);
  const needsYou = { [waiting.id]: true };

  // Badge counts exactly the two green working rows (alpha & beta).
  const working = visibleWorkingSessions([b.plainAgent, b.scratch], {}, needsYou);
  assert.deepEqual(working.map((s) => s.id), [alpha.id, beta.id]);
  assert.equal(visibleWorkingCount([b.plainAgent, b.scratch], {}, needsYou), 2);
  assert.equal(showWorkingMenuLabel(working.length), 'Show 2 working');

  // Search filter "Alpha" hides beta (1 of 2 working hidden).
  assert.equal(hiddenWorkingCount(working, new Set([alpha.id])), 1);
  // Needs-you filter hides both green working rows.
  assert.equal(hiddenWorkingCount(working, new Set([waiting.id])), 2);

  // Entering working reveal saves the prior filter without clobbering on re-entry.
  const first = beginWorkingReveal(null, { needsYouFilter: false, query: 'Alpha', returnRoute: null });
  assert.equal(first.savedQuery, 'Alpha');
  assert.equal(first.savedNeedsYouFilter, false);
  assert.equal(hasPausedFilter(first), true);

  const second = beginWorkingReveal(first, { needsYouFilter: false, query: '', returnRoute: 'git' });
  assert.equal(second, first, 'triggering reveal twice never loses the original saved filter');
  assert.equal(second.savedQuery, 'Alpha');
});

test('OT-05.27: AgentsInbox row menu offers Show 2 working when a filter hides one, reveals both, and restores filter on return', () => {
  const alpha = mk({ title: 'Alpha API', status: 'working' });
  const beta = mk({ title: 'Beta Billing', status: 'working' });
  let query = 'Alpha';
  let needsYouFilter = false;
  let workingReveal: ReturnType<typeof beginWorkingReveal> | null = null;
  const navigated: string[] = [];

  const wsStub = {
    currentId: 'w1',
    workingCount: 2,
    workingSessions: [alpha, beta],
    get workingSessionIds() { return new Set(this.workingSessions.map((s) => s.id)); },
    get needsYouFilter() { return needsYouFilter; },
    set needsYouFilter(v: boolean) { needsYouFilter = v; },
    get workingReveal() { return workingReveal; },
    openWorkingSessions() {
      workingReveal = beginWorkingReveal(workingReveal, { needsYouFilter, query, returnRoute: null });
      needsYouFilter = false;
      query = '';
      return true;
    },
    restoreWorkingReveal(opts?: { navigateBack?: boolean }) {
      const snap = workingReveal;
      if (!snap) return false;
      workingReveal = null;
      needsYouFilter = snap.savedNeedsYouFilter;
      query = snap.savedQuery;
      if (opts?.navigateBack && snap.returnRoute) navigated.push(snap.returnRoute);
      return true;
    },
  };

  // 1. With one working agent hidden by filter "Alpha", row menu and sort menu offer "Show 2 working".
  const items = workingRevealRowMenuItems(wsStub, 1, true);
  assert.equal(items[0].label, 'Show 2 working');
  const sortItems = workingRevealSortMenuItems(wsStub);
  assert.equal(sortItems[0].label, 'Show 2 working');
  assert.equal(sortItems[0].checked, false);

  // 2. Activating "Show 2 working" pauses the filter while saving "Alpha" and revealing both sessions.
  items[0].action!();
  assert.equal(query, '');
  assert.equal(needsYouFilter, false);
  assert.equal(wsStub.workingReveal?.savedQuery, 'Alpha');
  assert.equal(pausedFilterDescription(wsStub.workingReveal), '“Alpha”');
  assert.deepEqual([...wsStub.workingSessionIds], [alpha.id, beta.id]);

  // 3. AgentsInbox isFiltering() stays true during working reveal (expanding collapsed workspace groups)
  //    and clearFilters() restores the paused filter cleanly.
  const inboxUrl = new URL('../src/modules/agents/AgentsInbox.svelte', import.meta.url);
  const fns = componentFunctions(inboxUrl, ['isFiltering', 'clearFilters'], {
    ws: wsStub,
    query: '',
    clearSearch() { query = ''; },
  });
  assert.equal(fns.isFiltering(), true, 'working reveal bypasses collapsed workspace folds');

  // 4. While revealing, row menu offers "Restore previous filter" and sort menu reflects checked state.
  const revealItems = workingRevealRowMenuItems(wsStub, 0, true);
  assert.equal(revealItems[0].label, 'Restore previous filter');
  assert.equal(workingRevealSortMenuItems(wsStub)[0].checked, true);

  // 5. Restoring returns the exact prior filter "Alpha".
  fns.clearFilters();
  assert.equal(wsStub.workingReveal, null);
  assert.equal(query, 'Alpha');
  assert.equal(needsYouFilter, false);
  assert.deepEqual(navigated, []);
});

test('OT-05.27: workspace store wires working reveal, filter bridge, and restore', () => {
  const wsSrc = readFileSync(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), 'utf8');
  assert.match(wsSrc, /openWorkingSessions\(/);
  assert.match(wsSrc, /restoreWorkingReveal\(/);
  assert.match(wsSrc, /registerAgentsFilterBridge\(/);
  assert.match(wsSrc, /get workingSessions\(\): Session\[\]/);
});
