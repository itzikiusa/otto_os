import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

// G-255: the merge dialog never reads "no conflicts" when the dry-run could
// not tell — a failed request or a daemon `unknown` reason both say so.

const MODAL = new URL('../src/modules/git/MergeApprovalModal.svelte', import.meta.url);
const { uncheckedText } = componentFunctions(MODAL, ['uncheckedText'], {});
const clean = { conflicts: false, conflicted_files: [], up_to_date: false };

test('a clean preview says nothing extra', () => {
  assert.equal(uncheckedText(clean, false), null);
});

test('a daemon that could not tell names its reason', () => {
  assert.equal(
    uncheckedText({ ...clean, unknown: 'fatal: refusing to merge unrelated histories' }, false),
    'Couldn’t check for conflicts — fatal: refusing to merge unrelated histories',
  );
});

test('a rejected preview request is "couldn’t check", not clean', () => {
  assert.equal(uncheckedText(null, true), 'Couldn’t check for conflicts.');
});

test('a local merge never promises to stash an untracked-only checkout', () => {
  const { stashNote } = componentFunctions(MODAL, ['stashNote'], { plural: (n: number, name: string) => n + ' ' + name });
  const note = stashNote(1, false, true);
  assert.doesNotMatch(note, /They’ll be stashed/);
  assert.match(note, /untracked/i);
});

function localMerge() {
  const requests: unknown[] = [];
  const st = componentFunctions(MODAL, ['checkMerge', 'canMerge', 'doMerge'], {
    repoId: 'r', source: 'topic', target: 'main', strategy: 'merge_commit',
    merging: false, checking: false, status: { branch: 'old', changes: [] },
    statusError: null, preview: clean, previewFailed: false, error: null, errorHint: null,
    api: { get: async () => { throw new Error('offline'); } },
    git: {
      mergePreview: async () => clean,
      mergeBranch: async (_id: string, req: unknown) => { requests.push(req); return { status: 'up_to_date' }; },
    },
    loadErrorText: String, onmerged() {}, toasts: { success() {} },
  });
  return { st, requests };
}

test('a failed status check clears cached branch and stash advice and blocks merge until Retry', async () => {
  const { st, requests } = localMerge();
  const check = () => st.checkMerge('r', 'topic', 'main', () => true);
  const pending = check();
  assert.equal(st.status, null);
  assert.equal(st.canMerge(), false);
  await pending;
  assert.match(st.statusError, /offline/);
  await st.doMerge();
  assert.deepEqual(requests, []);
  st.api.get = async () => ({ branch: 'main', changes: [] });
  st.git.mergePreview = async () => { throw new Error('preview unavailable'); };
  await check();
  assert.equal(st.statusError, null);
  assert.deepEqual(st.status, { branch: 'main', changes: [] });
  assert.equal(st.previewFailed, true);
  assert.equal(st.canMerge(), true);
});

test('a late local preview cannot replace newer status and conflict evidence', async () => {
  const { st } = localMerge();
  const stale = deferred<unknown>();
  st.api.get = () => stale.promise;
  let live = true;
  const obsolete = st.checkMerge('old', 'topic', 'main', () => live);
  live = false;
  st.api.get = async () => ({ branch: 'main', changes: [] });
  st.git.mergePreview = async () => ({ ...clean, conflicts: true });
  await st.checkMerge('r', 'topic', 'main', () => true);
  stale.reject(new Error('offline'));
  await obsolete;
  assert.deepEqual(st.status, { branch: 'main', changes: [] });
  assert.equal(st.statusError, null);
  assert.equal(st.preview.conflicts, true);
});
