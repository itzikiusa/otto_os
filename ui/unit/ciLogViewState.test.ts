import { test, beforeEach } from 'node:test';
import assert from 'node:assert/strict';

// A localStorage for node: what a reload or restart reads back.
const mem = new Map<string, string>();
(globalThis as { localStorage?: unknown }).localStorage = {
  getItem: (k: string) => mem.get(k) ?? null,
  setItem: (k: string, v: string) => void mem.set(k, v),
  removeItem: (k: string) => void mem.delete(k),
};

const vs = await import('../src/modules/ci/jenkins/log/logViewState.svelte.ts');
const { defaultLogView, flushLogView, getLogPrefs, getLogView, hasLogView, logViewKey, patchLogView, prune, resetLogViewForTests, setLogPrefs, LOG_VIEW_KEY, MAX_AGE_MS, MAX_BUILDS } = vs;

beforeEach(() => resetLogViewForTests());

const KEY = logViewKey('c1', 'folder/svc-gateway', 334);

function leaveAndReturn(): void {
  // Another page, session or workspace: the component unmounts and mounts again.
}

test('leave and return (page / session switch): every kept field comes back from memory', () => {
  patchLogView(KEY, {
    mode: 'raw',
    all: 'closed',
    folds: { 's:build': true, 'b:42': false },
    anchor: { line: 1234, offset: 7 },
    find: { text: 'timeout', matchCase: true, hit: 3 },
    filters: { errors: true, warnings: false, stage: 's:deploy', kind: 'http', contains: 'argocd' },
    time: 'elapsed',
    follow: false,
  });
  leaveAndReturn();
  const back = getLogView(KEY);
  assert.equal(back.mode, 'raw');
  assert.equal(back.all, 'closed');
  assert.deepEqual(back.folds, { 's:build': true, 'b:42': false });
  assert.deepEqual(back.anchor, { line: 1234, offset: 7 });
  assert.deepEqual(back.find, { text: 'timeout', matchCase: true, hit: 3 });
  assert.deepEqual(back.filters, { errors: true, warnings: false, stage: 's:deploy', kind: 'http', contains: 'argocd' });
  assert.equal(back.time, 'elapsed');
  assert.equal(back.follow, false);
  // Another build keeps its own state.
  assert.deepEqual({ ...getLogView(logViewKey('c1', 'folder/svc-gateway', 333)), at: 0 }, defaultLogView());
  assert.equal(hasLogView(logViewKey('c1', 'folder/svc-gateway', 333)), false);
});

test('leave and return (reload / restart): the state is read back from storage', () => {
  patchLogView(KEY, { folds: { 'b:7': true }, anchor: { line: 99, offset: 0 }, find: { text: 'ERR', matchCase: false, hit: 1 } });
  setLogPrefs({ wrap: true, steps: true });
  flushLogView();
  resetLogViewForTests(true); // the page reloads: memory gone, storage kept
  const back = getLogView(KEY);
  assert.deepEqual(back.folds, { 'b:7': true });
  assert.deepEqual(back.anchor, { line: 99, offset: 0 });
  assert.equal(back.find.text, 'ERR');
  assert.deepEqual(getLogPrefs(), { wrap: true, steps: true });
});

test('a returned copy is not the stored one', () => {
  patchLogView(KEY, { folds: { a: true } });
  const v = getLogView(KEY);
  v.folds.b = true;
  v.filters.errors = true;
  assert.deepEqual(getLogView(KEY).folds, { a: true });
  assert.equal(getLogView(KEY).filters.errors, false);
});

test('a broken or hand-edited entry is repaired field by field', () => {
  mem.set(
    LOG_VIEW_KEY,
    JSON.stringify({
      builds: {
        [KEY]: { mode: 'weird', folds: { ok: true, bad: 'yes' }, anchor: { line: -1 }, find: { text: 5, hit: 2.5 }, filters: { errors: 'y', stage: 3 }, time: 'nope', at: 5 },
        junk: 7,
      },
      prefs: { wrap: 'x', steps: true },
    }),
  );
  resetLogViewForTests(true);
  const v = getLogView(KEY);
  assert.equal(v.mode, 'structured');
  assert.deepEqual(v.folds, { ok: true });
  assert.equal(v.anchor, null);
  assert.deepEqual(v.find, { text: '', matchCase: false, hit: 0 });
  assert.equal(v.filters.errors, false);
  assert.equal(v.filters.stage, null);
  assert.equal(v.time, 'clock');
  assert.equal(hasLogView('junk'), false);
  assert.deepEqual(getLogPrefs(), { wrap: null, steps: true });
  mem.set(LOG_VIEW_KEY, '{not json');
  resetLogViewForTests(true);
  assert.equal(hasLogView(KEY), false);
});

test('old entries are dropped by age, then the oldest past the count limit', () => {
  const now = 10 * MAX_AGE_MS;
  const map = new Map<string, ReturnType<typeof defaultLogView>>();
  map.set('stale', { ...defaultLogView(), at: now - MAX_AGE_MS - 1 });
  for (let i = 0; i < MAX_BUILDS + 5; i++) map.set(`b${i}`, { ...defaultLogView(), at: now - 1000 + i });
  prune(map, now);
  assert.equal(map.size, MAX_BUILDS);
  assert.equal(map.has('stale'), false);
  assert.equal(map.has('b0'), false);
  assert.equal(map.has('b4'), false);
  assert.equal(map.has('b5'), true);
  assert.equal(map.has(`b${MAX_BUILDS + 4}`), true);
});
