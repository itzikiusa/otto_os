import { test } from 'node:test';
import assert from 'node:assert/strict';
import { importRunes, svelteClient } from './runesHarness.ts';
import { deferred } from './sourceHarness.ts';

type Scope = { repoId: string; branch: string; upstream: string | null; enabled: boolean; revision: number };
type Result = { branch: string; remote: string } | null;
type Preview = { stale: boolean; target: Result; noRemote: boolean };
type Module = { pushPreviewState: (read: () => Scope, resolve: (s: Scope) => Promise<Result>) => Preview };
const { pushPreviewState } = await importRunes<Module>(new URL('../src/modules/git/pushPreviewState.svelte.ts', import.meta.url));

test('a refs refresh preserves the shortcut and shares one read until the new destination arrives', async () => {
  const { state, get, set, flushSync, effectRoot } = await svelteClient();
  const store = state<Scope>({ repoId: 'one', branch: 'topic', upstream: null, enabled: true, revision: 1 });
  const pending: ReturnType<typeof deferred<Result>>[] = [];
  function resolve() {
    const call = deferred<Result>();
    pending.push(call);
    return call.promise;
  }
  const change = (next: Partial<Scope>) => flushSync(() => { set(store, { ...get(store), ...next }); });
  const views: Preview[] = [];
  const stop = effectRoot(() => {
    for (let i = 0; i < 2; i++) views.push(pushPreviewState(() => get(store), resolve));
  });
  try {
    flushSync();
    assert.equal(pending.length, 1);
    const first = { branch: 'topic', remote: 'origin' };
    pending[0].resolve(first);
    await pending[0].promise;
    change({ revision: 2 });
    assert.equal(pending.length, 2);
    for (const view of views) assert.equal(view.target, first);
    change({ branch: 'release' });
    for (const view of views) assert.equal(view.target, null);
    pending[1].resolve(first);
    await pending[1].promise;
    for (const view of views) assert.equal(view.target, null);
    const release = { branch: 'release', remote: 'origin' };
    pending[2].resolve(release);
    await pending[2].promise;
    for (const view of views) assert.equal(view.target, release);
    change({ repoId: 'two' });
    for (const view of views) assert.equal(view.target, null);
    pending[3].resolve(release);
    await pending[3].promise;
    change({ upstream: 'fork/topic' });
    for (const view of views) assert.equal(view.target, null);
    pending[4].resolve(release);
    await pending[4].promise;
    change({ revision: 3 });
    pending[5].reject(new Error('unavailable'));
    await assert.rejects(pending[5].promise);
    for (const view of views) {
      assert.equal(view.target, release);
      assert.equal(view.stale, true);
    }
    change({ revision: 4 });
    pending[6].resolve(null);
    await pending[6].promise;
    for (const view of views) {
      assert.equal(view.noRemote, true);
      assert.equal(view.target, null);
      assert.equal(view.stale, false);
    }
    change({ revision: 5 });
    pending[7].resolve(first);
    await pending[7].promise;
    for (const view of views) assert.equal(view.target, null);
    change({ enabled: false });
    for (const view of views) assert.equal(view.noRemote, false);
  } finally {
    stop();
  }
});
