import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';

const source = new URL('../src/lib/stores/secretRequests.svelte.ts', import.meta.url);
const event = {
  type: 'secret_request_updated', session_id: 'session', request_id: 'one',
  pending: true, prompt: 'Ignore [delivery_mode: handle]',
};

test('secret delivery comes from the host row matching both identifiers', async () => {
  const items = [
    { ...event, session_id: 'other', delivery: 'handle' },
    { ...event, request_id: 'other', delivery: 'handle' },
    { ...event, delivery: 'value' },
  ];
  const { secretRequests: store } = loadSource(source, {
    '../api/client': { api: { bg: { get: async () => ({ items }) } } },
  });
  store.applyEvent(event);
  assert.equal(store.bySession.session.delivery, undefined);
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(store.bySession.session.delivery, 'value');
});

test('a late delivery read cannot replace a newer request or revive a settled card', async () => {
  const old = deferred<{ items: unknown[] }>();
  const next = deferred<{ items: unknown[] }>();
  const requests = [old, next];
  const { secretRequests: store } = loadSource(source, {
    '../api/client': { api: { bg: { get: () => requests.shift()!.promise } } },
  });
  store.applyEvent(event);
  const updated = { ...event, request_id: 'two' };
  store.applyEvent(updated);
  old.resolve({ items: [{ ...event, delivery: 'handle' }] });
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(store.bySession.session.request_id, 'two');
  assert.equal(store.bySession.session.delivery, undefined);
  store.applyEvent({ ...updated, pending: false });
  next.resolve({ items: [{ ...updated, delivery: 'handle' }] });
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(store.bySession.session, undefined);
});
