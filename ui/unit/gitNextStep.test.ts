// Git's commit card (lib/gitNextStep.ts): ONE primary that follows the
// checkout's state, and the state in words for the repository header.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { changeCount, forgeLabel, prStepPossible, primaryStep, stateWords, type GitActionState } from '../src/lib/gitNextStep.ts';

const S: GitActionState = { changes: 0, branch: 'feat/x', upstream: 'origin/feat/x', ahead: 0, remote: true, forge: true, prNumber: null };

test('the primary walks Commit and push → Push (↑N) → Create pull request → Open pull request', () => {
  assert.deepEqual(primaryStep({ ...S, changes: 3 }), { kind: 'commit', label: 'Commit and push' });
  assert.deepEqual(primaryStep({ ...S, ahead: 2 }), { kind: 'push', label: 'Push (↑2)' });
  assert.deepEqual(primaryStep(S), { kind: 'create-pr', label: 'Create pull request' });
  assert.deepEqual(primaryStep({ ...S, prNumber: 7 }), { kind: 'pr', label: 'Open pull request' });
});

test('a clean, synced default branch has no next step (no PR from main into main)', () => {
  for (const branch of ['main', 'master']) {
    assert.equal(primaryStep({ ...S, branch, upstream: `origin/${branch}` }).kind, 'none');
    // Work on it still commits and pushes.
    assert.equal(primaryStep({ ...S, branch, upstream: `origin/${branch}`, ahead: 1 }).kind, 'push');
  }
  // Another branch tracking main (a worktree's topic branch) still offers a PR.
  assert.equal(primaryStep({ ...S, branch: 'feat/x', upstream: 'origin/main' }).kind, 'create-pr');
});

test('no "Create pull request" until the branch’s PR lookup has answered', () => {
  assert.equal(primaryStep({ ...S, prChecked: false }).kind, 'none');
  assert.equal(primaryStep({ ...S, prChecked: true }).kind, 'create-pr');
  // Commit and push never wait for it.
  assert.equal(primaryStep({ ...S, prChecked: false, ahead: 1 }).kind, 'push');
});

test('nowhere to push: the primary only commits; unpublished branches publish', () => {
  assert.deepEqual(primaryStep({ ...S, changes: 1, remote: false, upstream: null, forge: false }), { kind: 'commit', label: 'Commit' });
  assert.deepEqual(primaryStep({ ...S, changes: 1, branch: null }), { kind: 'commit', label: 'Commit' });
  assert.deepEqual(primaryStep({ ...S, upstream: null }), { kind: 'publish', label: 'Publish branch' });
  assert.equal(primaryStep({ ...S, remote: false, forge: false, upstream: null }).kind, 'none');
});

test('the header says the state in words', () => {
  const base = { changes: 0, ahead: 0, behind: 0, upstream: 'origin/feat/x', branch: 'feat/x' };
  assert.equal(stateWords(base), 'Clean');
  assert.equal(stateWords({ ...base, changes: 3, ahead: 2 }), '3 files changed · ↑2 not pushed');
  assert.equal(stateWords({ ...base, changes: 1 }), '1 file changed');
  assert.equal(stateWords({ ...base, upstream: null }), 'not published');
  assert.equal(stateWords({ ...base, behind: 4 }), '↓4 to pull');
});

test('forge names: only the forges Otto opens pull requests on', () => {
  assert.equal(forgeLabel({ forge: 'github' } as never), 'GitHub');
  assert.equal(forgeLabel({ forge: 'unrecognized', provider: 'bitbucket' } as never), 'Bitbucket');
  assert.equal(forgeLabel({ forge: null, provider: null } as never), null);
  assert.equal(forgeLabel(null), null);
});

// History's step card (Create / Open pull request over the checked-out
// commit) mounts only where a PR step can exist: each mount asks the forge
// (accounts + open PRs), so a clean default branch or a forge-less repo
// must not mount it.
test('a pull request step is possible only on a clean, pushed, non-default branch of a forge repo', () => {
  assert.equal(prStepPossible(S), true);
  assert.equal(prStepPossible({ ...S, branch: 'main', upstream: 'origin/main' }), false);
  assert.equal(prStepPossible({ ...S, branch: 'master', upstream: 'origin/master' }), false);
  assert.equal(prStepPossible({ ...S, forge: false }), false);
  assert.equal(prStepPossible({ ...S, changes: 1 }), false);
  assert.equal(prStepPossible({ ...S, ahead: 1 }), false);
  assert.equal(prStepPossible({ ...S, upstream: null }), false);
});

test('capped status counts hidden untracked entries once alongside tracked changes', () => {
  const changes = ['modified', 'untracked', 'untracked'].map(kind => ({
    path: kind, kind, orig_path: null, staged: false, unstaged: true,
  })) as Parameters<typeof changeCount>[0]['changes'];
  assert.equal(changeCount({ changes }), 3);
  assert.equal(changeCount({ changes, untracked_truncated: true, untracked_total: 5001 }), 5002);
});
