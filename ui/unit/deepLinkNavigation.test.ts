import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';
import * as deepLink from '../src/lib/deepLink.ts';

function navigation(module: 'agents' | 'threads') {
  const router = { module, parts: [module, 'alpha'] };
  const replies = [deferred<{ workspace_id: string }>(), deferred<{ workspace_id: string }>()];
  let next = 0;
  const switches: string[] = [];
  const opened: string[] = [];
  const errors: string[] = [];
  const store = {
    currentId: 'work', sessionById: new Map(), threadPanes: [],
    async select(id: string) { switches.push(id); this.currentId = id; return true; },
    openSession(id: string) { opened.push(id); },
  };
  const { prepareDeepLink, openSessionDeepLink } = loadSource(new URL('../src/lib/deepLinkOpen.ts', import.meta.url), {
    './api/client': { api: { get: () => replies[next++].promise } }, './router.svelte': { router },
    './deepLink': deepLink, './stores/sessionBuckets': { opensInThreads: () => false },
    './stores/sessionScope': { SCRATCH_WORKSPACE_ID: 'scratch' }, './toast.svelte': { toasts: { error: (message: string) => errors.push(message) } },
  });
  const go = () => module === 'threads' ? prepareDeepLink(store, 'alpha', 'thread') : openSessionDeepLink(store, 'alpha');
  return { go, router, replies, opened, switches, errors, store };
}

test('a late thread lookup no longer changes workspace after moving to another result', async () => {
  const { go, router, replies, switches } = navigation('threads');
  const first = go();
  router.parts[1] = 'beta';
  replies[0].resolve({ workspace_id: 'old' });
  assert.equal(await first, false);
  assert.deepEqual(switches, []);
});

test('a session lookup cannot switch the user back from a subsequent workspace selection', async () => {
  const { go, store, replies, switches, opened } = navigation('agents');
  const first = go();
  store.currentId = 'another';
  replies[0].resolve({ workspace_id: 'old' });
  await first;
  assert.deepEqual(switches, []);
  assert.deepEqual(opened, []);
});

test('a repeated link may finish first and only the latest visit can navigate', async () => {
  const { go, replies, switches, opened, errors } = navigation('agents');
  const first = go();
  const last = go();
  replies[1].resolve({ workspace_id: 'correct' });
  await last;
  replies[0].resolve({ workspace_id: 'old' });
  await first;
  assert.deepEqual(switches, ['correct']);
  assert.deepEqual(opened, ['alpha']);
  assert.deepEqual(errors, []);
});
