// The Threads list (threadInbox.ts): the words a row shows, the workspace
// headings its rows keep their place under, and the counts above it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import type { Session } from '../src/lib/api/types';

const hook =
  'export async function resolve(s, c, n) {' +
  "  if (/^\\.{1,2}\\//.test(s) && !/\\.[a-z]+$/i.test(s)) { try { return await n(s + '.ts', c); } catch {} }" +
  '  return n(s, c);' +
  '}';
register('data:text/javascript,' + encodeURIComponent(hook));

const { familyCounts, inboxClass, inboxScore, splitPinnedFamilies, workspaceSections, statusWord, waitingWord, elapsed } = await import('../src/modules/threads/threadInbox.ts');
const { inboxOrder, placedRows } = await import('../src/modules/threads/threadFamilies.ts');
const { SCRATCH_ID } = await import('../src/lib/stores/sessionBuckets.ts');

const s = (id: string, h: number, parent?: string): Session =>
  ({ id, title: id, last_active_at: `2026-11-23T${String(h).padStart(2, '0')}:00:00Z`, meta: parent ? { parent_session_id: parent } : {} }) as unknown as Session;
const parentOf = (x: Session): string | null => ((x.meta as Record<string, unknown>).parent_session_id as string | undefined) ?? null;
/** A thread of a workspace, started at hour `h`. */
const made = (id: string, ws: string, h: number, parent?: string): Session =>
  ({ ...s(id, h, parent), workspace_id: ws, created_at: `2026-11-20T${String(h).padStart(2, '0')}:00:00Z` }) as Session;

test('a state and the unread flag give the class', () => {
  assert.equal(inboxClass('needs-you', true), 'needs');
  assert.equal(inboxClass('failed', false), 'failed');
  for (const k of ['working', 'stale']) assert.equal(inboxClass(k, true), 'working');
  // Idle with background work running: calm, not Working (D-06).
  assert.equal(inboxClass('running', false), 'rest');
  assert.equal(inboxClass('running', true), 'done');
  assert.equal(inboxClass('idle', true), 'done');
  assert.equal(inboxClass('stopped', false), 'rest');
});

test('the status word vocabulary', () => {
  assert.equal(statusWord('needs', { kinds: ['command'] }), 'Approval');
  assert.equal(statusWord('needs', { kinds: ['question'] }), 'Question');
  assert.equal(statusWord('needs', {}), 'Approval');
  assert.equal(statusWord('failed'), 'Failed');
  assert.equal(statusWord('failed', { limited: true }), 'Limited');
  assert.equal(statusWord('done'), 'Done');
  assert.equal(statusWord('working'), 'Working');
  assert.equal(statusWord('working', { workingSince: 1000, now: 19_500 }), 'Working 18 s');
  assert.equal(statusWord('rest'), null);
  assert.equal(waitingWord(['question', 'mcp_elicitation']), 'Question');
  assert.equal(waitingWord(['question', 'file_change']), 'Approval');
  assert.equal(elapsed(125_000), '2m');
  assert.equal(elapsed(3_900_000), '1h 5m');
});

test('the ⌘K switcher ranks needs you, working, failed, done, then the rest', () => {
  const ranked = (['rest', 'done', 'failed', 'working', 'needs'] as const).map((c) => [c, inboxScore(c)] as const).sort((a, b) => a[1] - b[1]);
  assert.deepEqual(ranked.map(([c]) => c), ['needs', 'working', 'failed', 'done', 'rest']);
});

test('subagents: their own words and the roll-up the parent shows', async () => {
  const { subagentWord } = await import('../src/modules/threads/threadInbox.ts');
  const { childRollup } = await import('../src/modules/threads/runtime/childThreads.ts');
  const subagentRollup = (subs: { title: string; key: string }[]) => childRollup(subs.map((s) => ({ title: s.title, word: subagentWord(s.key) })));
  assert.deepEqual(['needs-you', 'working', 'running', 'failed', 'stopped', 'idle'].map((k) => subagentWord(k)), ['Needs you', 'Working', 'Working', 'Failed', 'Stopped', 'Done']);
  assert.deepEqual(
    subagentRollup([{ title: 'tests', key: 'working' }, { title: 'api', key: 'needs-you' }, { title: 'docs', key: 'failed' }, { title: 'lint', key: 'idle' }]),
    { total: 4, working: 1, needsYou: 1, failed: 1, needing: 'api' },
  );
  // A subagent stopped on its usage limit says Limited and rolls up like Failed.
  assert.equal(subagentWord('failed', { limited: true }), 'Limited');
  assert.deepEqual(
    childRollup([{ title: 'docs', word: 'Limited' }, { title: 'lint', word: 'Failed' }]),
    { total: 2, working: 0, needsYou: 0, failed: 2, needing: null },
  );
});

test('a family stays together under its lead, and a folded lead still says who is under it', () => {
  const list = [made('lead', 'w1', 5), made('kid', 'w1', 4, 'lead'), made('lead2', 'w1', 6), made('kid2', 'w1', 3, 'lead2')];
  const rows = (folded?: (id: string) => boolean) => workspaceSections(list, parentOf, () => 'otto_os', folded)[0].rows;
  assert.deepEqual(rows().map((r) => [r.session.id, r.child]), [['lead2', false], ['kid2', true], ['lead', false], ['kid', true]]);
  const folded = rows((id) => id === 'lead');
  assert.deepEqual(folded.map((r) => r.session.id), ['lead2', 'kid2', 'lead']);
  assert.deepEqual(folded[2].kids, ['kid']);
});

// A thread waiting on the person is "Approval" in the main list, never in the
// Working fold — whichever source says it waits (each pinned on its own).
test('runtime approval: the row’s awaiting_permission status (runtime_waiting) makes it needs-you', async () => {
  const { sessionState } = await import('../src/lib/status.ts');
  const st = sessionState({ kind: 'agent', status: 'working', meta: { runtime: 'structured', runtime_waiting: true } } as never, 'working');
  assert.equal(st.key, 'needs-you');
  assert.equal(inboxClass(st.key, false), 'needs');
  assert.equal(statusWord('needs', { kinds: ['command'] }), 'Approval');
});

test('a pending request known live lifts a still-"working" row out of Working', () => {
  assert.equal(inboxClass('working', false, 1), 'needs');
  assert.equal(inboxClass('working', false, 0), 'working');
});

test('MCP ask: a waiting approval card counts as a pending permission request → Approval', () => {
  // threadInbox.svelte.ts kindsOf adds 'permission' for a waiting MCP card.
  const kinds = ['permission'];
  assert.equal(inboxClass('working', false, kinds.length), 'needs');
  assert.equal(waitingWord(kinds), 'Approval');
});

test('subagent approval: a working family with a waiting subagent counts as both, and its parent rolls up Needs you', async () => {
  const { childRollup } = await import('../src/modules/threads/runtime/childThreads.ts');
  const { subagentWord } = await import('../src/modules/threads/threadInbox.ts');
  const kid = s('kid', 2, 'lead');
  const lead = s('lead', 1);
  const cls: Record<string, string> = { lead: 'working', kid: inboxClass('needs-you', false) };
  assert.deepEqual(familyCounts([lead, kid], parentOf, (x) => cls[x.id] === 'needs', (x) => cls[x.id] === 'working'), { needs: 1, working: 1 });
  // The parent's own row: its subagents' roll-up says one needs the person.
  assert.equal(childRollup([{ title: 'kid', word: subagentWord('needs-you') }]).needsYou, 1);
});

test('each thread is scored and dated once per pass, not once per sort comparison', () => {
  // A score can walk a row's whole state (threadRowState); with a few hundred
  // threads the sort's n·log n comparator calls dominated a switch.
  const list = Array.from({ length: 300 }, (_, i) => s('t' + i, i % 24, i % 7 === 0 && i > 0 ? 't' + (i - 7) : undefined));
  let scored = 0;
  let dated = 0;
  const rows = inboxOrder(list, (x) => (scored++, Number(x.id.slice(1)) % 5), parentOf, undefined, (x) => (dated++, x.last_active_at));
  assert.equal(rows.length, list.length);
  assert.ok(scored <= list.length, `score ran ${scored} times for ${list.length} threads`);
  assert.ok(dated <= list.length, `at ran ${dated} times for ${list.length} threads`);
});

const NAMES: Record<string, string> = { w1: 'otto_os', w2: 'Harbor' };
const shape = (list: Session[], folded?: (id: string) => boolean) =>
  workspaceSections(list, parentOf, (id) => NAMES[id] ?? 'No workspace', folded).map((g) => [g.label, g.count, g.rows.map((r) => r.session.id)]);

test('rows sit under their workspace by name, newest created first, wherever their activity is', () => {
  const list = [made('a', 'w1', 1), made('b', 'w1', 5), made('c', 'w2', 3), made('x', 'gone', 2)];
  const expected = [['Harbor', 1, ['c']], ['No workspace', 1, ['x']], ['otto_os', 2, ['b', 'a']]];
  assert.deepEqual(shape(list), expected);
  // The same threads, active in another order and listed in another order: nothing moves.
  const later = list.map((x, i) => ({ ...x, status: i % 2 ? 'working' : 'idle', last_active_at: `2026-11-24T0${9 - i}:00:00Z` }) as Session).reverse();
  assert.deepEqual(shape(later), expected);
});

test('status, last activity and unread on several rows move no row and no workspace', () => {
  const list = [
    made('a', 'w1', 1), made('b', 'w1', 5), made('kid', 'w1', 6, 'a'), made('kid2', 'w1', 7, 'a'),
    made('c', 'w2', 3), made('d', 'w2', 3), made('e', SCRATCH_ID, 9),
  ];
  const order = (rows: Session[]) => ({
    list: shape(rows),
    // Pinned rows and the "Group by project" folders are placed the same way.
    placed: placedRows(rows, parentOf).map((r) => r.session.id),
    pinned: placedRows(splitPinnedFamilies(rows, rows.filter((x) => x.id === 'a' || x.id === 'c'), parentOf).pinned, parentOf).map((r) => r.session.id),
  });
  const expected = {
    list: [['Harbor', 2, ['c', 'd']], ['otto_os', 4, ['b', 'a', 'kid2', 'kid']], ['No workspace', 1, ['e']]],
    placed: ['e', 'b', 'c', 'd', 'a', 'kid2', 'kid'],
    pinned: ['c', 'a', 'kid2', 'kid'],
  };
  assert.deepEqual(order(list), expected);
  const at = (h: number) => `2026-11-25T${String(h).padStart(2, '0')}:00:00Z`;
  const changes: Record<string, Partial<Session>>[] = [
    // The oldest starts working, another waits for the person, a third ends unread.
    { a: { status: 'working', last_active_at: at(9) }, c: { status: 'needs_you' as never, meta: { runtime: 'structured', runtime_waiting: true } }, d: { status: 'exited', last_active_at: at(8), meta: { thread_seen_at: at(1) } } },
    { kid: { status: 'working', last_active_at: at(12), meta: { parent_session_id: 'a', runtime_waiting: true } }, b: { status: 'exited', last_active_at: at(2) } },
    { e: { status: 'working', last_active_at: at(20) }, d: { status: 'working', last_active_at: at(21), meta: { thread_seen_at: at(22) } } },
  ];
  let now = list;
  for (const change of changes) {
    now = now.map((x) => ({ ...x, ...change[x.id] }) as Session);
    // The stores list the latest activity first, so the input order changes with it.
    for (const input of [now, [...now].reverse(), [...now].sort((x, y) => y.last_active_at.localeCompare(x.last_active_at))]) assert.deepEqual(order(input), expected);
  }
});

test('two threads made in the same moment keep one order, whatever order they load in', () => {
  const pair = [made('p', 'w1', 4), made('q', 'w1', 4)];
  assert.deepEqual(shape(pair), shape([...pair].reverse()));
});

test('a family stays whole in its lead’s workspace, and folds under it', () => {
  const list = [made('lead', 'w1', 1), made('kid', 'w2', 9, 'lead'), made('other', 'w2', 2)];
  assert.deepEqual(shape(list), [['Harbor', 1, ['other']], ['otto_os', 2, ['lead', 'kid']]]);
  assert.deepEqual(shape(list, (id) => id === 'lead')[1], ['otto_os', 2, ['lead']]);
});

test('the counts add up families: a lead and its agents are one, and may both wait and work', () => {
  const list = [made('lead', 'w1', 1), made('k1', 'w1', 2, 'lead'), made('k2', 'w1', 3, 'lead'), made('solo', 'w2', 4), made('calm', 'w2', 5)];
  const waits = new Set(['k1']);
  const works = new Set(['lead', 'k1', 'k2', 'solo']);
  assert.deepEqual(familyCounts(list, parentOf, (x) => waits.has(x.id), (x) => works.has(x.id)), { needs: 1, working: 2 });
  assert.deepEqual(familyCounts([], parentOf, () => true, () => true), { needs: 0, working: 0 });
});
