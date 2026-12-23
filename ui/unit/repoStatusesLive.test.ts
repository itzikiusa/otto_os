import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mountScript } from './componentScript.ts';
import { loadSource } from './sourceHarness.ts';
import { onScreen } from '../src/lib/onScreen.ts';

// The branch labels of rows, panes and lists share the places the daemon has
// for watched repositories.
const src = (p: string): URL => new URL(`../src/${p}`, import.meta.url);
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

function live() {
  const held = new Set<string>();
  const log: string[] = [];
  const mod = loadSource(src('lib/stores/repoStatuses.svelte.ts'), {
    svelte: { untrack: <T>(fn: () => T) => fn() },
    '../pageActive.svelte': { usePageActive: () => () => true },
    './git.svelte': { git: { subscribeRepo: (id: string) => { held.add(id); log.push('+' + id); return () => { held.delete(id); log.push('-' + id); }; } } },
  }, { queueMicrotask });
  return { held, log, max: mod.MAX_LIVE_REPOS as number, repos: mod.liveRepos };
}

test('all rows of the window together keep at most the shared number of repos live', async () => {
  const l = live();
  const rows = Array.from({ length: l.max + 6 }, (_, i) => ({ id: `r${i}` }));
  for (const r of rows) l.repos.set(r, [r.id]);
  await flush();
  assert.equal(l.held.size, l.max);
  assert.ok(!l.held.has(`r${l.max}`));
  // A row that scrolls away gives its place to one that waited.
  l.repos.drop(rows[0]);
  await flush();
  assert.equal(l.held.size, l.max);
  assert.ok(!l.held.has('r0') && l.held.has(`r${l.max}`));
});

test('a long list never pushes out the rows and panes that show one repo', async () => {
  const l = live();
  l.repos.set('list', Array.from({ length: 40 }, (_, i) => `w${i}`));
  await flush();
  assert.equal(l.held.size, l.max);
  for (const id of ['a', 'b', 'c']) l.repos.set(id, [id]);
  await flush();
  assert.equal(l.held.size, l.max);
  for (const id of ['a', 'b', 'c', 'w0']) assert.ok(l.held.has(id), id);
});

test('two rows of one repo share it, and re-rendering a row does not drop it', async () => {
  const l = live();
  l.repos.set('x', ['r']);
  l.repos.set('y', ['r']);
  await flush();
  l.repos.drop('x');
  l.repos.set('x', ['r']);
  l.repos.drop('y');
  await flush();
  assert.deepEqual(l.log, ['+r']);
  l.repos.drop('x');
  await flush();
  assert.deepEqual(l.log, ['+r', '-r']);
});

test('an Agents row holds a place only while it is on screen', async () => {
  let seen!: (on: boolean) => void, ids!: () => unknown[];
  const session = { id: 's', title: 'T', provider: 'claude', cwd: '/w', workspace_id: 'w', meta: {} };
  const ui = await mountScript(src('modules/agents/AgentsInboxRow.svelte'), {
    expose: ['visible'],
    props: { session, project: null, child: false, status: {}, strong: false, kind: 'terminal', branch: null, repoId: 'r1', selected: false, inPane: false, tip: '', stateKey: '', select: null, drag: null, onclick() {}, onmenu() {}, onrename: undefined, close: null },
    imports: {
      '../../lib/stores/now.svelte': { rel: String },
      '../../lib/stores/repoStatuses.svelte': { useRepoStatuses: (f: typeof ids) => { ids = f; } },
      '../../lib/sessionRow': { sessionRowIcon: () => 'terminal' },
      '../../lib/onScreen': { onScreen: (f: typeof seen) => { seen = f; return () => {}; } },
    },
  });
  assert.deepEqual(ids(), [null], 'a short group renders every row, on screen or not');
  seen(true);
  assert.deepEqual(ids(), ['r1']);
  seen(false);
  assert.deepEqual(ids(), [null]);
  ui.stop();
});

test('one observer tells each row whether it shows', () => {
  const g = globalThis as Record<string, any>;
  const was = g.IntersectionObserver;
  const made: { fire: (rows: object[]) => void; watched: Set<unknown> }[] = [];
  g.IntersectionObserver = class {
    watched = new Set<unknown>();
    fire: (rows: object[]) => void;
    constructor(cb: (rows: object[]) => void) { this.fire = cb; made.push(this); }
    observe(n: unknown) { this.watched.add(n); }
    unobserve(n: unknown) { this.watched.delete(n); }
  };
  try {
    const log: string[] = [];
    const a = {} as HTMLElement, b = {} as HTMLElement;
    const offA = onScreen((on) => log.push('a ' + on))(a);
    onScreen((on) => log.push('b ' + on))(b);
    assert.equal(made.length, 1);
    made[0].fire([{ target: a, isIntersecting: true }, { target: b, isIntersecting: false }]);
    assert.deepEqual(log, ['a true', 'b false']);
    offA();
    made[0].fire([{ target: a, isIntersecting: false }]);
    assert.deepEqual(log, ['a true', 'b false']);
    assert.deepEqual([...made[0].watched], [b]);
  } finally { g.IntersectionObserver = was; }
});
