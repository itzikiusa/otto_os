import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

// G-241: Stash with message… (name + include untracked); the Stash button stays one click.

test('a prompt checkbox writes its state back on OK, and not on Cancel', () => {
  const { confirmer } = loadSource(new URL('../src/lib/confirm.svelte.ts', import.meta.url), {});
  const box = { label: 'Include untracked files', checked: true };
  void confirmer.promptText('Stash as', { checkbox: box, allowEmpty: true });
  assert.equal(confirmer.checkboxLabel, 'Include untracked files');
  assert.equal(confirmer.checkboxChecked, true);
  confirmer.checkboxChecked = false;
  confirmer.inputValue = 'login wip';
  confirmer.submit();
  assert.equal(box.checked, false);
  const other = { label: 'x', checked: true };
  void confirmer.promptText('again', { checkbox: other });
  confirmer.checkboxChecked = false;
  confirmer.dismiss();
  assert.equal(other.checked, true, 'Cancel leaves it as it was');
  void confirmer.promptText('plain');
  assert.equal(confirmer.checkboxLabel, '', 'a later prompt has no checkbox');
});

function toolbar(answer: string | null, untick: boolean) {
  const posts: unknown[] = [];
  const fns = componentFunctions(new URL('../src/modules/git/GitToolbar.svelte', import.meta.url), ['stashOp', 'stashWithMessage', 'loadStashes'], {
    repoId: 'R', status: { branch: 'main' }, claimVerb: () => () => {}, DONE: { save: 'Stashed' }, stashes: [], gitBridge: { stashCount: {} },
    onstatus() {}, onrefresh() {}, toasts: { success() {}, warn() {} }, toastError() {}, toastStashDropped() {}, needResolution: () => '',
    api: { post: async (url: string, body: unknown) => { posts.push(JSON.parse(JSON.stringify({ url, body }))); return { changes: [] }; }, get: async () => [] },
    confirmer: { promptText: async (_m: string, opts: { checkbox: { checked: boolean } }) => { if (untick) opts.checkbox.checked = false; return answer; } },
  });
  return { fns, posts };
}

test('Stash with message sends the name and the untracked choice', async () => {
  const t = toolbar('half-done login', true);
  await t.fns.stashWithMessage();
  assert.deepEqual(t.posts, [{ url: '/repos/R/stash', body: { op: 'save', message: 'half-done login', include_untracked: false } }]);
});

test('the Stash button\'s request is unchanged, and a cancelled prompt stashes nothing', async () => {
  const t = toolbar(null, false);
  await t.fns.stashWithMessage();
  assert.equal(t.posts.length, 0);
  await t.fns.stashOp('save');
  assert.deepEqual(t.posts, [{ url: '/repos/R/stash', body: { op: 'save' } }]);
});
