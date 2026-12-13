import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

// G-138: a refused commit keeps git's whole output (a hook's lint report)
// beside the composer; the toast carries only its first line.

const WIP = new URL('../src/modules/git/WipPanel.svelte', import.meta.url);
const REPORT = 'git commit failed (exit 1):\nlint error 1\nlint error 2';

function harness(fail: boolean) {
  const errors: [string, string][] = [];
  const ctx = componentFunctions(WIP, ['commit'], {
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
  assert.deepEqual(h.errors, [['Couldn’t commit the changes', 'git commit failed (exit 1):']]);
  assert.equal(h.ctx.subject, 'feat: x', 'the typed message stays');
});

test('the next successful commit clears it', async () => {
  const h = harness(false);
  await h.ctx.commit();
  assert.equal(h.ctx.commitError, null);
});
