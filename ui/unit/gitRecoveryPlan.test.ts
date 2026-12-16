import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { planRowKey } from '../src/modules/git/gitopsPlan.ts';

test('a dropped prefix does not give squash or fixup a previous commit', async () => {
  const plan = { commits: [{ action: 'drop' }, { action: 'drop' }, { action: 'pick' }, { action: 'pick' }] };
  const h = componentFunctions(new URL('../src/modules/git/RecoveryTools.svelte', import.meta.url), ['planKey', 'firstKeptIndex'], {
    plan, busy: false, planRowKey,
  });
  for (const key of ['s', 'f']) {
    const e = { key, preventDefault() {} };
    await h.planKey(e, 2);
    assert.equal(plan.commits[2].action, 'pick');
    await h.planKey(e, 3);
    assert.equal(plan.commits[3].action, key === 's' ? 'squash' : 'fixup');
  }
});

test('recovery refuses destructive rebase operations after leaving the repository during confirmation', async () => {
  for (const action of ['skip', 'abort']) {
    const writes: string[] = [];
    const h = componentFunctions(new URL('../src/modules/git/RecoveryTools.svelte', import.meta.url), ['run', 'rebaseAction'], {
      id: 'repo', alive: true, busy: false, error: '', confirmer: { ask: async () => true },
      api: { post: async (url: string) => { writes.push(url); return { changes: [] }; } },
      git: { setStatus() {} }, refresh: async () => {},
    });
    const pending = h.rebaseAction(action);
    h.alive = false;
    await pending;
    assert.deepEqual(writes, []);
  }
});

test('a failed rebase preview cannot leave an older plan available for submission', async () => {
  const h = componentFunctions(new URL('../src/modules/git/RecoveryTools.svelte', import.meta.url), ['run', 'preview'], {
    id: 'repo', alive: true, busy: false, error: '', plan: { onto_sha: 'old' }, onto: 'main', loadErrorText: String,
    api: { get: async () => { throw new Error('offline'); } },
  });
  await h.preview();
  assert.match(h.error, /offline/);
  assert.equal(h.plan, null);
});
