// The live tab's saved accounts: re-read when they change elsewhere, never a
// previous workspace's, and kept when a read fails.
import assert from 'node:assert/strict';
import test from 'node:test';
import { loadRunes } from './componentInit.ts';
import { deferred } from './sourceHarness.ts';

test('saved logins belong to the open workspace and survive a failed read', async () => {
  const slow = deferred<{ id: string }[]>();
  let answer: (id: string) => Promise<{ id: string }[]> = () => slow.promise;
  const { SavedLogins } = loadRunes('modules/browser/savedLogins.svelte', {
    imports: { 'lib/api/browser': { listCredentials: (id: string) => answer(id) } },
  });
  const l = new SavedLogins();
  const old = l.read('A');
  answer = async (id) => [{ id: `${id}1` }];
  await l.read('B');
  slow.resolve([{ id: 'A1' }]);
  await old;
  assert.deepEqual(l.rows, [{ id: 'B1' }]);
  answer = async () => { throw new Error('offline'); };
  await l.read('B');
  assert.deepEqual(l.rows, [{ id: 'B1' }]);
  await l.read(null);
  assert.deepEqual(l.rows, []);
});
