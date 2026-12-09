import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

// G-197: a diverged pull with no pull.rebase / pull.ff asks merge or rebase
// once (with the incoming subjects) and keeps the answer per repo; a
// fast-forward or a configured repo pulls as before, without a question.

function flow(status: Record<string, unknown>, configured: boolean | undefined, answer: string | null) {
  const store = new Map<string, string>();
  const asked: string[] = [];
  const pulls: unknown[] = [];
  const ctx = componentFunctions(new URL('../src/modules/git/pullFlow.ts', import.meta.url), ['divergedChoice', 'commitLines', 'runPull', 'reportPull'], {
    git: { statusById: { r1: { branch: 'main', upstream: 'origin/main', ...status } }, pull: async (...a: unknown[]) => (pulls.push(a), { status: {} }) },
    lsGet: (k: string) => store.get(k) ?? null, lsSet: (k: string, v: string) => void store.set(k, v),
    api: { get: async () => ({ mode: 'merge', configured }) },
    gitApi: { pushOutlook: async () => ({ removed: [{ sha: 's', author: 'Dana', subject: 'theirs' }], removed_total: 1 }) },
    confirmer: { choose: async (m: string) => (asked.push(m), { value: answer }) },
    plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`,
    pullReport: () => ({ tone: 'success', title: '', body: '' }), toasts: { success() {}, error() {} },
    loadErrorText: String, isDirtyGitRefusal: () => false,
  });
  return { ctx: ctx as Record<string, any>, asked, pulls, store };
}

test('diverged and unconfigured: asks once with the incoming subjects, then remembers', async () => {
  const f = flow({ ahead: 2, behind: 3 }, false, 'rebase');
  assert.equal(await f.ctx.divergedChoice('r1'), 'rebase');
  assert.match(f.asked[0], /3 commits arrived on origin\/main, and main has 2 commits it doesn’t\.\n\n• theirs \(Dana\)/);
  assert.equal(await f.ctx.divergedChoice('r1'), 'rebase');
  assert.equal(f.asked.length, 1, 'kept per repo');
  await f.ctx.runPull('r1', () => {});
  assert.equal(JSON.parse(JSON.stringify(f.pulls[0]))[2], 'rebase', 'the pull uses the answer');
});

test('a fast-forward, a configured repo or an older daemon pulls without a question', async () => {
  for (const [st, cfg] of [[{ ahead: 0, behind: 3 }, false], [{ ahead: 2, behind: 3 }, true], [{ ahead: 2, behind: 3 }, undefined]] as const) {
    const f = flow(st, cfg, 'merge');
    assert.equal(await f.ctx.divergedChoice('r1'), undefined);
    assert.equal(f.asked.length, 0);
  }
});

test('canceling the question pulls nothing', async () => {
  const f = flow({ ahead: 1, behind: 1 }, false, null);
  await f.ctx.runPull('r1', () => {});
  assert.equal(f.pulls.length, 0);
  assert.equal(f.store.size, 0);
});
