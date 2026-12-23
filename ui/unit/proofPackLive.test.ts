// An open Proof Pack follows findings triaged and repo rules changed elsewhere:
// no loading state, the last pack stays when the read fails, and the exported
// snapshot is left alone.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const view = (getProofPack: (id: string) => Promise<unknown>, over: Record<string, unknown> = {}) =>
  componentFunctions(new URL('../src/modules/git/ProofPackView.svelte', import.meta.url), ['follow'], {
    pack: { tag: 'old' }, loading: false, loadErr: '', exportedMd: '# snapshot', loadGeneration: 1, followSeq: 0, getProofPack, ...over,
  });

test('a change elsewhere replaces the pack with no loading state', async () => {
  const c = view(async () => ({ tag: 'new' }));
  const pending = c.follow('r1');
  assert.equal(c.loading, false);
  await pending;
  assert.equal(c.pack.tag, 'new');
  assert.equal(c.exportedMd, '# snapshot');
});

test('a failed read, one for another review and an overtaken one change nothing', async () => {
  const failed = view(async () => { throw new Error('offline'); });
  await failed.follow('r1');
  assert.equal(failed.pack.tag, 'old');
  assert.equal(failed.loadErr, '');

  const answers = [deferred<unknown>(), deferred<unknown>()];
  let n = 0;
  const c = view(() => answers[n++].promise);
  const first = c.follow('r1');
  const second = c.follow('r1');
  answers[1].resolve({ tag: 'second' });
  await second;
  answers[0].resolve({ tag: 'first' });
  await first;
  assert.equal(c.pack.tag, 'second');

  const other = deferred<unknown>();
  const moved = view(() => other.promise);
  const late = moved.follow('r1');
  moved.loadGeneration++; // another review opened
  other.resolve({ tag: 'late' });
  await late;
  assert.equal(moved.pack.tag, 'old');
});
