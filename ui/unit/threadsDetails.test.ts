// A thread's details (threadDetails.ts): what Changes says, and one git action
// that follows the checkout's state.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { changeStats, gitAction, panelFoot, workingLineTotals, type GitActionState } from '../src/modules/threads/threadDetails.ts';

test('details show changed files when a working summary excludes uncounted text from line totals', () => {
  const text = { path: 'a.txt', old_path: null, is_binary: false, hunks: [], added: 8, deleted: 2 };
  const unknown = { path: 'large.txt', old_path: null, is_binary: false, hunks: [], too_large: true };
  const partial = workingLineTotals({ files: [text, unknown], total_added: 8, total_deleted: 2 });
  assert.deepEqual(changeStats(2, partial), { clean: false, fileLabel: '2 files', lines: null });
  const binary = { ...unknown, is_binary: true };
  assert.deepEqual(workingLineTotals({ files: [text, binary] }), { added: 8, deleted: 2 });
  assert.deepEqual(workingLineTotals({ files: [{ ...text, too_large: true }] }), { added: 8, deleted: 2 });
});

test('folded and expanded details only report a clean checkout when status confirms it', () => {
  const zero = { added: 0, deleted: 0 };
  assert.equal(changeStats(1, zero, 'path').fileLabel, '1 path');
  assert.deepEqual(changeStats(1, zero), { clean: false, fileLabel: '1 file', lines: null });
  assert.deepEqual(changeStats(2, null), { clean: false, fileLabel: '2 files', lines: null });
  assert.deepEqual(changeStats(undefined, zero), { clean: false, fileLabel: null, lines: null });
  const edits = { added: 0, deleted: 52 };
  assert.deepEqual(changeStats(2, edits), { clean: false, fileLabel: null, lines: edits });
  assert.deepEqual(changeStats(0, edits), { clean: true, fileLabel: null, lines: null });
});

const S: GitActionState = { changes: 0, branch: 'feat/x', upstream: 'origin/feat/x', ahead: 0, remote: true, forge: true, prNumber: null };

test('the git action walks Commit → Push → Create PR → PR #N', () => {
  assert.deepEqual(gitAction({ ...S, changes: 3 }), { kind: 'commit', label: 'Commit' });
  assert.deepEqual(gitAction({ ...S, upstream: null }), { kind: 'publish', label: 'Publish branch' });
  assert.deepEqual(gitAction({ ...S, ahead: 1 }), { kind: 'push', label: 'Push 1 commit' });
  assert.equal(gitAction({ ...S, ahead: 4 }).label, 'Push 4 commits');
  assert.deepEqual(gitAction(S), { kind: 'create-pr', label: 'Create PR' });
  assert.deepEqual(gitAction({ ...S, prNumber: 12 }), { kind: 'pr', label: 'PR #12' });
});

test('new local work comes before the open pull request; nothing to do says so', () => {
  assert.equal(gitAction({ ...S, prNumber: 12, changes: 1 }).kind, 'commit');
  assert.equal(gitAction({ ...S, prNumber: 12, ahead: 2 }).kind, 'push');
  // No remote: nothing to push or open a PR on.
  assert.equal(gitAction({ ...S, remote: false, forge: false, upstream: null }).kind, 'none');
  // Detached HEAD: no branch to publish.
  assert.equal(gitAction({ ...S, branch: null, upstream: null }).kind, 'none');
});

test('the panel ends with the thread’s details: rows, or one line when they are off, and none under a file', () => {
  for (const tab of ['changes', 'browser', 'more', 'tasks', 'subagent', 'pr', 'side', 'connections']) {
    assert.equal(panelFoot(tab, '/w/otto', true), 'rows', tab);
    assert.equal(panelFoot(tab, '/w/otto', false), 'line', tab);
  }
  // A file reads full height, whatever the setting.
  assert.equal(panelFoot('files', '/w/otto', true), null);
  assert.equal(panelFoot('files', '/w/otto', false), null);
  // No folder known: no empty card.
  for (const none of [null, undefined, '']) assert.equal(panelFoot('changes', none, true), null);
});
