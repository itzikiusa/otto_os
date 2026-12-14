import { CommitCanceled } from '../src/lib/gitCommit.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

// G-138: a refused commit keeps git's whole output (a hook's lint report)
// beside the composer. Only an unavailable card needs a fallback toast.

const WIP = new URL('../src/modules/git/WipPanel.svelte', import.meta.url);
const REPORT = 'git commit failed (exit 1):\nlint error 1\nlint error 2';

function harness(fail: boolean) {
  const errors: [string, string][] = [];
  const ctx = componentFunctions(WIP, ['commit', 'submitCommit'], {
    claimCommit: () => ({ startPush() {}, release() {} }),
    alive: true, composerRepo: 'r1', composer: { revealFailure: () => true }, tick: async () => {},
    CommitCanceled,
    composerMessage: (subject: string) => subject,
    repoId: 'r1', committing: false, staging: false, subject: 'feat: x', body: '', virtualAll: false, inStaged: [], amend: false,
    signCfg: null, signOn: false, preview: () => null, branchName: "feature", commitError: 'an older failure', draftedAt: null, selectedPath: null,
    git: { commit: async () => { if (fail) throw { status: 409, message: REPORT }; return { sha: 'a'.repeat(40), status: { branch: null } }; } },
    loadErrorText: (e: { message: string }) => e.message,
    toasts: { error: (t: string, b: string) => errors.push([t, b]), success: () => {}, push: () => {} }, amendPublished: null,
    onstatus: () => {}, oncommitted: () => {}, runPush: async () => {},
  });
  return { ctx, errors };
}

test('a failed commit keeps the whole report inline', async () => {
  const h = harness(true);
  await h.ctx.commit();
  assert.equal(h.ctx.commitError, REPORT);
  assert.deepEqual(h.errors, []);
  assert.equal(h.ctx.subject, 'feat: x', 'the typed message stays');
});

test('a hidden composer keeps the report and announces one fallback', async () => {
  const { ctx, errors } = harness(true);
  ctx.composer.revealFailure = () => false;
  await ctx.commit();
  assert.equal(ctx.commitError, REPORT);
  assert.deepEqual(errors, [['Couldn’t commit the changes', 'git commit failed (exit 1):']]);
});

for (const change of ['unmount', 'repository', 'branch']) {
  test('a late failure does not overwrite another draft after ' + change, async () => {
    const { ctx, errors } = harness(true);
    const pending = ctx.commit();
    if (change === 'branch') ctx.branchName = 'other';
    if (change === 'repository') ctx.composerRepo = 'r2';
    if (change === 'unmount') ctx.alive = false;
    ctx.commitError = 'preserve this report';
    await pending;
    assert.equal(ctx.commitError, 'preserve this report');
    assert.deepEqual(errors, [['Couldn’t commit the changes', 'git commit failed (exit 1):']]);
  });
}

test('the next successful commit clears it', async () => {
  const h = harness(false);
  await h.ctx.commit();
  assert.equal(h.ctx.commitError, null);
});

test('declining a commit prompt is neutral even after an earlier failure', async () => {
  const { ctx, errors } = harness(false);
  ctx.git.commit = async () => { throw new CommitCanceled(); };
  await ctx.commit(true);
  assert.equal(ctx.commitError, null);
  assert.equal(ctx.committing, false);
  assert.equal(ctx.subject, 'feat: x');
  assert.deepEqual(errors, []);
});
