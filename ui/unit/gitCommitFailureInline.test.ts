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

test('clearing the dirty panel still notifies its owner, while a replaced repository is left alone', async () => {
  for (const field of ['alive', 'composerRepo']) {
    const { ctx, errors } = harness(false);
    let closes = 0;
    ctx.onstatus = () => { ctx[field] = field === 'alive' ? false : 'r2'; };
    ctx.oncommitted = () => { closes++; };
    await ctx.commit();
    assert.equal(closes, field === 'alive' ? 1 : 0);
    assert.deepEqual(errors, []);
  }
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

test('changing checkout while materializing the virtual selection stops before commit', async () => {
  const { ctx, errors } = harness(false);
  ctx.virtualAll = true;
  ctx.inStaged = [{ path: 'a' }];
  ctx.git.stage = async () => ({ branch: 'other' });
  let calls = 0;
  ctx.git.commit = async () => { calls++; return { sha: 'abc', status: {} }; };
  await ctx.commit();
  assert.equal(calls, 0);
  assert.ok(ctx.commitError || errors.length);
});

test('commit options are captured before virtual staging, including Undo eligibility', async () => {
  const { ctx } = harness(false);
  ctx.virtualAll = true;
  ctx.inStaged = [{ path: 'a' }];
  ctx.git.stage = async () => ({ branch: 'feature' });
  let sent: any, undo: any;
  ctx.git.commit = async (_id: string, body: unknown) => { sent = body; return { sha: 'abc', status: {} }; };
  ctx.toasts.push = (...args: unknown[]) => { undo = args.at(-1); };
  const pending = ctx.commit();
  ctx.amend = true;
  ctx.signOn = true;
  await pending;
  assert.equal(sent.amend, false);
  assert.equal(sent.sign, undefined);
  assert.equal(undo.action.label, 'Undo');
});

test('a late success preserves the new branch’s failure, selection and amend state', async () => {
  const { ctx } = harness(false);
  const pending = ctx.commit();
  ctx.branchName = 'other';
  ctx.selectedPath = 'b';
  ctx.commitError = 'other failure';
  ctx.amend = true;
  await pending;
  assert.equal(ctx.selectedPath, 'b');
  assert.equal(ctx.commitError, 'other failure');
  assert.equal(ctx.amend, true);
});
