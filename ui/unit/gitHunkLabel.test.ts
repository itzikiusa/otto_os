import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { hunkAction, hunkRange } from '../src/modules/git/hunkLabel.ts';

test('a hunk header reads as the lines it covers', () => {
  assert.equal(hunkRange('@@ -40,9 +41,12 @@ fn main() {'), 'Lines 41 to 52');
  assert.equal(hunkRange('@@ -1,3 +1,3 @@'), 'Lines 1 to 3');
  assert.equal(hunkRange('@@ -7 +7 @@'), 'Line 7');
  // A part that only removes a whole file is named by its old lines.
  assert.equal(hunkRange('@@ -1,5 +0,0 @@'), 'Lines 1 to 5');
  assert.equal(hunkRange('Binary files differ'), 'Binary files differ');
});

test('hunk buttons say what happens to the commit, and count picked lines', () => {
  assert.equal(hunkAction('stage', 0), 'Include this part');
  assert.equal(hunkAction('unstage', 0), 'Leave this part out');
  assert.equal(hunkAction('discard', 0), 'Discard this part');
  assert.equal(hunkAction('stage', 1), 'Include 1 line');
  assert.equal(hunkAction('unstage', 4), 'Leave out 4 lines');
  assert.equal(hunkAction('discard', 2), 'Discard 2 lines');
});

// ── "Leave this part out" while nothing is staged yet ───────────────────────
const lines = [{ origin: '-', content: 'old' }, { origin: '+', content: 'new' }];
const shown = { header: '@@ -1 +1 @@', lines };
const req = { path: 'a.ts', hunk_index: 0, hunk_header: shown.header, op: 'unstage' };

/** `fail`: which write breaks. `index` is what git holds staged, before and after. */
function leave(staged: unknown[], fail: Partial<Record<'stage' | 'stage-hunk' | 'unstage', string>> = {}, halfStaged: string[] = []) {
  const posts: { url: string; body: any }[] = [];
  const refreshed: string[] = [];
  const index = new Set<string>();
  const mod = loadSource(new URL('../src/modules/git/wip/leavePartOut.ts', import.meta.url), {
    '../../../lib/api/client': {
      api: {
        post: async (url: string, body: any) => {
          posts.push({ url, body });
          const verb = url.split('/').at(-1) as 'stage' | 'stage-hunk' | 'unstage';
          if (verb === 'stage') for (const p of fail.stage ? halfStaged : body.paths) index.add(p);
          if (fail[verb]) throw new Error(fail[verb]);
          if (verb === 'unstage') for (const p of body.paths) {
            assert.ok(index.has(p), 'git refuses a path it does not know: ' + p);
            index.delete(p);
          }
          return { ok: true };
        },
        get: async (url: string) => (url.includes('/status')
          ? { changes: ['a.ts', 'b.ts'].map((path) => ({ path, staged: index.has(path) })) }
          : { files: staged }),
      },
    },
    '../../../lib/stores/git.svelte': { git: { refreshStatus: (id: string) => refreshed.push(id) } },
    './wipDiffUrl': { wipDiffUrl: () => '/diff' },
  });
  return { run: () => mod.leavePartOut('r1', ['a.ts', 'b.ts'], [], req, shown), posts, refreshed, index };
}
const asShown = [{ path: 'a.ts', fingerprint: 'f1', hunks: [{ header: '@@ -1,1 +1,1 @@', lines: lines.map((l) => ({ ...l })) }] }];

test('leaving a part out includes every file, then takes just that part back', async () => {
  const t = leave(asShown);
  await t.run();
  assert.deepEqual(t.posts.map((p) => p.url), ['/repos/r1/stage', '/repos/r1/stage-hunk']);
  assert.equal(t.posts[0].body.paths.join(), 'a.ts,b.ts');
  // The staged side's own header and fingerprint go with it.
  assert.equal(t.posts[1].body.op, 'unstage');
  assert.equal(t.posts[1].body.hunk_header, '@@ -1,1 +1,1 @@');
  assert.equal(t.posts[1].body.fingerprint, 'f1');
  assert.equal(t.refreshed.length, 0);
});

test('a file that changed underneath is not guessed at: the part stays, and nothing stays staged', async () => {
  const t = leave([{ path: 'a.ts', fingerprint: 'f1', hunks: [{ header: shown.header, lines: [{ origin: '+', content: 'other' }] }] }]);
  await assert.rejects(t.run(), /changed since this diff was shown/);
  assert.deepEqual(t.posts.map((p) => p.url), ['/repos/r1/stage', '/repos/r1/unstage']);
  assert.equal(t.index.size, 0);
  assert.deepEqual(t.refreshed, ['r1'], 'the staged state is re-read');
});

test('when the second step fails the staging goes back to what it was, with git’s own error', async () => {
  const t = leave(asShown, { 'stage-hunk': 'patch does not apply' });
  await assert.rejects(t.run(), /^Error: patch does not apply$/);
  assert.deepEqual(t.posts.map((p) => p.url), ['/repos/r1/stage', '/repos/r1/stage-hunk', '/repos/r1/unstage']);
  assert.equal(t.posts[2].body.paths.join(), 'a.ts,b.ts');
  assert.equal(t.index.size, 0, 'never more staged than the person chose');
  assert.deepEqual(t.refreshed, ['r1']);
});

test('when the first step fails only what git did stage is put back', async () => {
  const none = leave(asShown, { stage: 'index.lock exists' });
  await assert.rejects(none.run(), /index\.lock exists/);
  assert.deepEqual(none.posts.map((p) => p.url), ['/repos/r1/stage'], 'nothing to undo');
  const half = leave(asShown, { stage: 'the answer was lost' }, ['b.ts']);
  await assert.rejects(half.run(), /the answer was lost/);
  assert.equal(half.posts.at(-1)!.body.paths.join(), 'b.ts');
  assert.equal(half.index.size, 0);
});

test('a staging that can’t be put back says so', async () => {
  const t = leave(asShown, { 'stage-hunk': 'patch does not apply', unstage: 'offline' });
  await assert.rejects(t.run(), /may all be staged now\. Check what is included.*patch does not apply/);
  assert.deepEqual(t.refreshed, ['r1']);
});
