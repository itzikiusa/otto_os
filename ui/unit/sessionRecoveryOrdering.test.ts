import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';

const settle = () => new Promise<void>((resolve) => setImmediate(resolve));
const path = (file: string) => new URL(`../src/lib/stores/${file}.ts`, import.meta.url);
const turn = (id: string, text = id) => ({ id, role: 'assistant', blocks: [{ kind: 'text', md: text }] });
const page = (ids: string[], cursor = '0') => ({
  turns: ids.map((id) => turn(id)), stats: { turns: ids.length }, cursor, has_earlier: cursor !== '0',
});
const ids = (conversation: { turns: {id: string}[] }) => Array.from(conversation.turns, (t) => t.id);

function conversationStore(get: (url: string) => Promise<unknown>) {
  const { transcript } = loadSource(path('transcript.svelte'), {
    '../api/client': { api: { get, bg: { post: async () => {} } } },
    '../win': { winKey: (k: string) => k },
  }, {}, { relative: true });
  const release = transcript.acquireView({sessionId: 'a'});
  return { transcript, release, c: transcript.peek('a') };
}

test('a reconnect page cannot rewind a growing turn or reorder a new one', async () => {
  const stale = deferred<unknown>(), fresh = deferred<unknown>();
  let reads = 0;
  const { transcript, release, c } = conversationStore(async () =>
    ++reads === 1 ? page(['a','b']) : reads === 2 ? stale.promise : fresh.promise);
  await settle();
  transcript.resyncVisible();
  c.applyDelta('15', [turn('b','complete'), turn('c')]);
  stale.resolve(page(['a','b']));
  await settle();
  assert.deepEqual(ids(c), ['a','b','c']);
  assert.equal(c.turns[1].blocks[0].md, 'complete');
  assert.equal(reads, 3, 'the reconnect gap still needs a coherent page');
  fresh.resolve(page(['a','x','b','c']));
  await settle();
  assert.deepEqual(ids(c), ['a','x','b','c']);
  release();
});

test('a shorter replacement transcript drops vanished turns even with a shared prefix', async () => {
  let read = 0;
  const { transcript, release, c } = conversationStore(async () => read++ ? page(['a','b']) : page(['a','b','c']));
  await settle();
  c.applyDelta('15', [turn('c')]);
  c.applyDelta('10', [turn('b')]);
  await settle();
  assert.deepEqual(ids(c), ['a','b']);
  assert.equal(c.transcript.stats.turns, 2);
  transcript.resyncVisible();
  await settle();
  assert.deepEqual(ids(c), ['a','b']);
  release();
});

test('aborted oversized delta recovery is retried even on a warm switch back', async () => {
  let read = 0;
  const obsolete = deferred<unknown>();
  const { transcript, release, c } = conversationStore(async () =>
    ++read === 1 ? page(['a']) : read === 2 ? obsolete.promise : page(['a','b']));
  await settle();
  c.applyDelta('10', []);
  release();
  obsolete.resolve(page(['a']));
  await settle();
  const again = transcript.acquireView({ sessionId: 'a' });
  await settle();
  assert.deepEqual(ids(c), ['a','b']);
  again();
});

test('late failed history page cannot mask a replacement transcript', async () => {
  const history = deferred<unknown>();
  let read = 0;
  const { transcript, release, c } = conversationStore(async (url) =>
    url.includes('before=') ? history.promise : read++ ? page(['b'], '20') : page(['a'], '10'));
  await settle();
  const pending = c.loadEarlier();
  transcript.resyncVisible();
  await settle();
  history.reject(new Error('obsolete read'));
  await pending;
  assert.deepEqual(ids(c), ['b']);
  assert.equal(c.error, null);
  release();
});

test('a pre-turn usage read cannot roll back the post-turn token count', async () => {
  const early = deferred<unknown>();
  let reads = 0;
  const { sessionUsage } = loadSource(path('sessionUsage.svelte'), {
    '../api/client': { api: { get: async () => ++reads === 1 ? early.promise : { total_tokens: 150 } } },
  });
  const pending = sessionUsage.loadSession('a');
  sessionUsage.invalidate('a');
  await sessionUsage.loadSession('a');
  early.resolve({ total_tokens: 90 });
  await pending;
  assert.equal(sessionUsage.bySession.a.total_tokens, 150);
});

test('an invalidation during a refresh survives closing before the trailing read completes', async () => {
  const stale = deferred<unknown>(), trailing = deferred<unknown>();
  let read = 0;
  const { transcript, release, c } = conversationStore(async () =>
    ++read === 1 ? page(['a']) : read === 2 ? stale.promise : read === 3 ? trailing.promise : page(['a','b']));
  await settle();
  transcript.resyncVisible();
  c.applyDelta('10', []);
  stale.resolve(page(['a']));
  await settle();
  release();
  trailing.resolve(page(['a']));
  await settle();
  const again = transcript.acquireView({ sessionId: 'a' });
  await settle();
  assert.deepEqual(ids(c), ['a','b']);
  again();
});

test('reconnect retaining a contiguous earlier page keeps the cursor for the next older page', async () => {
  let reads = 0;
  const { transcript, release, c } = conversationStore(async (url) => {
    if (url.includes('before=30')) return page(['a','b'], '10');
    if (url.includes('before=10')) return page(['oldest']);
    return ++reads === 1 ? page(['c','d'], '30') : page(['d','e'], '40');
  });
  await settle();
  await c.loadEarlier();
  transcript.resyncVisible();
  await settle();
  assert.deepEqual(ids(c), ['a','b','c','d','e']);
  assert.equal(c.transcript.cursor, '10');
  await c.loadEarlier();
  assert.deepEqual(ids(c), ['oldest','a','b','c','d','e']);
  release();
});
