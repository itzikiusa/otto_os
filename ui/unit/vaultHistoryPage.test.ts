// Edit history that refreshes while it is open (live updates, B/V2): the newest
// page is re-read and joined to the older pages already loaded.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { HISTORY_PAGE, joinHistory } from '../src/modules/vault/historyPage.ts';

const rows = (from: number, to: number, tag = '') => Array.from({ length: from - to + 1 }, (_, i) => ({ id: String(from - i), tag }));

test('new edits go on top and older pages stay', () => {
  const shown = rows(400, 1);
  const out = joinHistory(rows(402, 203, 'fresh'), shown, false);
  assert.equal(out.rows.length, 402);
  assert.deepEqual(out.rows.slice(0, 3).map((r) => r.id), ['402', '401', '400']);
  assert.equal(out.rows[0].tag, 'fresh');
  assert.equal(out.rows.at(-1)!.id, '1');
  assert.equal(new Set(out.rows.map((r) => r.id)).size, 402);
  assert.equal(out.more, false);
});

test('a short page is the whole history', () => {
  const out = joinHistory(rows(3, 1), rows(5, 1), true);
  assert.deepEqual(out.rows.map((r) => r.id), ['3', '2', '1']);
  assert.equal(out.more, false);
});

test('more new edits than one page: no hidden gap', () => {
  const out = joinHistory(rows(900, 701), rows(500, 301), false);
  assert.equal(out.rows.length, HISTORY_PAGE);
  assert.equal(out.more, true, 'the rest is behind “Load older edits”');
});

/** RecoveryView's own functions, with one revision open on a file the daemon says is at `disk`. */
function openRevision() {
  const disk = { hash: 'h1', raw: 'one' };
  const restored: unknown[] = [];
  const rev = { id: 'r1', path: 'a.md', before: 'zero', after: 'one' };
  const view = componentFunctions(new URL('../src/modules/vault/RecoveryView.svelte', import.meta.url), ['follow', 'useMoved', 'restoreRevision'], {
    vault: { current: { id: 1 }, wsId: 'w', historyPath: 'a.md', refreshTree: async () => {}, refreshOpenNote: async () => {} },
    mode: 'history', ready: true, loading: false, busy: false, detailLoading: false, listFailed: false, seq: 1, owed: 0, error: '',
    revisions: [rev], more: false, selected: rev, currentHash: 'h1', currentContent: 'one', moved: null,
    joinHistory, vaultHistory: async () => [rev], readCurrent: async () => ({ ...disk }),
    restoreVaultRevision: async (...args: unknown[]) => { restored.push(args.at(-1)); }, load: async () => {},
    toasts: { success() {} }, loadErrorText: String,
  });
  const refresh = async () => { view.owed = 1; await view.follow(new AbortController().signal); };
  return { view, disk, restored, refresh };
}

test('a file saved after an edit was opened keeps the hash its restore is checked against', async () => {
  const { view, disk, restored, refresh } = openRevision();
  await refresh();
  assert.equal(view.moved, null, 'unchanged: nothing to say');
  Object.assign(disk, { hash: 'h2', raw: 'an agent wrote this' });
  await refresh();
  assert.deepEqual([view.currentHash, view.currentContent], ['h1', 'one']);
  assert.equal(view.moved!.hash, 'h2');
  await view.restoreRevision('before');
  assert.deepEqual(restored, ['h1'], 'the daemon refuses it: the file moved');
});

test('the person accepts the new version, and a file changed back needs no answer', async () => {
  const { view, disk, restored, refresh } = openRevision();
  Object.assign(disk, { hash: 'h2', raw: 'two' });
  await refresh();
  Object.assign(disk, { hash: 'h1', raw: 'one' });
  await refresh();
  assert.equal(view.moved, null);
  Object.assign(disk, { hash: 'h2', raw: 'two' });
  await refresh();
  view.useMoved();
  assert.deepEqual([view.currentHash, view.currentContent, view.moved], ['h2', 'two', null]);
  await view.restoreRevision('before');
  assert.deepEqual(restored, ['h2']);
});
