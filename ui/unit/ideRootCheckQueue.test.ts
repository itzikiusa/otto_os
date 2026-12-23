import assert from 'node:assert/strict';
import { test } from 'node:test';
import { CHILD_LIMIT, RootCheckQueue, submodulePaths, type RootCheckState } from '../src/modules/ide/git/ideRootCheckQueue.ts';
import { tipPlacement } from '../src/modules/ide/git/ideTreeTip.ts';

const settle = async (): Promise<void> => { for (let i = 0; i < 20; i++) await Promise.resolve(); };

function setup(paths: string[], kids: Record<string, string[]> = {}, limit = 2) {
  const known = new Map<string, RootCheckState>();
  const open = new Map<string, (s: RootCheckState | Error) => void>();
  const asked: string[] = [];
  let most = 0, changes = 0;
  const queue = new RootCheckQueue({
    items: () => paths,
    state: (p) => known.get(p) ?? 'unknown',
    check: (p) => new Promise((yes, no) => {
      asked.push(p);
      open.set(p, (s) => { open.delete(p); if (s instanceof Error) no(s); else { known.set(p, s); yes(s); } });
      most = Math.max(most, open.size);
    }),
    children: async (p) => kids[p] ?? [],
  }, () => { changes++; }, limit);
  const answer = async (p: string, s: RootCheckState | Error = 'checked'): Promise<void> => { open.get(p)!(s); await settle(); };
  return { queue, asked, answer, open, known, most: () => most, changes: () => changes };
}

test('dozens of closed folders are checked two at a time, those on screen first, each once', async () => {
  const paths = Array.from({ length: 40 }, (_, i) => '/w/s' + i);
  const t = setup(paths);
  t.queue.sync(new Set(['/w/s30', '/w/s31']));
  assert.deepEqual(t.asked, ['/w/s30', '/w/s31']);
  assert.deepEqual(t.queue.summary, { pending: 40, failed: 0 });
  // Scrolling while they run starts nothing, and only changes who is next.
  for (let i = 0; i < 25; i++) t.queue.sync(new Set(['/w/s' + i]));
  assert.equal(t.asked.length, 2);
  t.queue.sync(new Set(['/w/s12']));
  await t.answer('/w/s30');
  assert.equal(t.asked[2], '/w/s12');
  while (t.open.size) await t.answer([...t.open.keys()][0]);
  assert.equal(t.most(), 2);
  assert.equal(t.asked.length, 40);
  assert.equal(new Set(t.asked).size, 40);
  assert.deepEqual(t.queue.summary, { pending: 0, failed: 0 });
  t.queue.sync(new Set(paths));
  assert.equal(t.asked.length, 40);
  assert.ok(t.changes() > 0);
});

test('a folder that could not be read stays "not checked" until it is asked again', async () => {
  const t = setup(['/w/a', '/w/b']);
  t.queue.sync(new Set());
  await t.answer('/w/a', new Error('offline'));
  await t.answer('/w/b', 'unknown');
  assert.deepEqual(t.queue.summary, { pending: 0, failed: 2 });
  t.queue.sync(new Set(['/w/a']));
  assert.equal(t.asked.length, 2);
  t.queue.retry();
  await t.answer('/w/a');
  await t.answer('/w/b');
  assert.deepEqual(t.queue.summary, { pending: 0, failed: 0 });
});

test('a folder of repositories is looked into one level, and what is left out is said', async () => {
  const many = Array.from({ length: CHILD_LIMIT + 5 }, (_, i) => '/w/big/r' + i);
  const t = setup(['/w/big', '/w/sub'], { '/w/big': many, '/w/sub': ['/w/sub/vendor/x'], '/w/sub/vendor/x': ['/never'] });
  t.queue.sync(new Set());
  await t.answer('/w/big', 'none');
  await t.answer('/w/sub');
  assert.deepEqual(t.queue.summary, { pending: CHILD_LIMIT + 1, failed: 5 });
  while (t.open.size) await t.answer([...t.open.keys()][0]);
  assert.equal(t.asked.includes('/never'), false);
  assert.deepEqual(t.queue.summary, { pending: 0, failed: 5 });
});

test('a folder opened meanwhile is not asked again, a hidden page starts nothing, another project starts over', async () => {
  const t = setup(['/w/a', '/w/b', '/w/c'], {}, 1);
  t.known.set('/w/a', 'checked');
  t.queue.sync(new Set());
  await settle();
  assert.deepEqual(t.asked, ['/w/b']);
  t.queue.pause();
  await t.answer('/w/b');
  assert.deepEqual(t.asked, ['/w/b']);
  assert.deepEqual(t.queue.summary, { pending: 1, failed: 0 });
  t.queue.sync(new Set());
  const late = t.open.get('/w/c')!;
  t.queue.reset();
  late('checked');
  await settle();
  assert.equal(t.queue.summary.pending, 3);
});

test('submodules are read from .gitmodules, and only inside the repository', () => {
  assert.deepEqual(submodulePaths('[submodule "a"]\n\tpath = libs/a\n\turl = x\n[submodule "b"]\n  path="b c/"\n[submodule "bad"]\n\tpath = ../out\n[submodule "abs"]\n\tpath = /etc\n'), ['libs/a', 'b c']);
  assert.deepEqual(submodulePaths('Example\n'), []);
});

test('the tooltip opens beside the pane, never over the names in it', () => {
  const pane = { left: 60, right: 360, top: 80, bottom: 700 };
  const row = { left: 60, right: 360, top: 300, bottom: 322 };
  const ltr = tipPlacement(row, pane, { w: 1200, h: 720 }, { w: 200, h: 40 }, false);
  assert.ok(ltr.left >= pane.right);
  assert.equal(ltr.top, 300);
  const mirrored = { left: 840, right: 1140, top: 80, bottom: 700 };
  const rtl = tipPlacement({ ...row, left: 840, right: 1140 }, mirrored, { w: 1200, h: 720 }, { w: 200, h: 40 }, true);
  assert.ok(rtl.left + 200 <= mirrored.left);
  // Level with a row at the very bottom, but inside the window.
  assert.ok(tipPlacement({ ...row, top: 700, bottom: 722 }, pane, { w: 1200, h: 720 }, { w: 200, h: 90 }, false).top + 90 <= 720);
  // A pane as wide as the window: still inside it.
  const full = tipPlacement({ ...row, left: 0, right: 390 }, { left: 0, right: 390, top: 0, bottom: 800 }, { w: 390, h: 800 }, { w: 300, h: 40 }, false);
  assert.ok(full.left >= 0 && full.left + 300 <= 390);
});
