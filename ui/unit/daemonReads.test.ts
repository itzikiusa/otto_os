// Real transport with a deterministic daemon and a compressed retry clock.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

function fixture(fetch: (url: string, init?: RequestInit) => Promise<Response>) {
  const { daemonReads } = loadSource(new URL('../src/lib/daemonReads.ts', import.meta.url), {}, {
    TypeError,
    setTimeout: (fn: () => void) => setTimeout(fn, 0),
  });
  const client = loadSource(new URL('../src/lib/api/client.ts', import.meta.url), {
    '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
    '../daemonReads': { daemonReads },
    './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
  }, { location: { port: '7700', origin: 'http://localhost:7700' }, fetch });
  return { client, daemonReads, request: (method = 'GET', signal?: AbortSignal) => client.laneFetch('int', '/workspaces/ws/repos', { method, signal }) };
}

test('healthy reads fail normally, transient startup failures retry within bounds, errors remain readable', async () => {
  let calls = 0;
  const h = fixture(async () => {
    if (++calls === 2) throw new TypeError('connection refused');
    return new Response('still unavailable', { status: 503 });
  });
  assert.equal((await h.request()).status, 503);
  assert.equal(calls, 1);
  h.daemonReads.resume();
  const final = await h.request();
  assert.equal(calls, 6);
  assert.equal(final.status, 503);
  assert.equal(await final.text(), 'still unavailable');
});

test('no automatic mutation replay or retry of a rejected token, denied, rate-limited or missing resource', async () => {
  const methods: string[] = [];
  let status = 503;
  const h = fixture(async (_, init) => {
    methods.push(init!.method!);
    return new Response(null, { status });
  });
  h.daemonReads.resume();
  for (const method of ['POST', 'PUT', 'PATCH', 'DELETE']) assert.equal((await h.request(method)).status, 503);
  for (status of [401, 403, 404, 429]) assert.equal((await h.request()).status, status);
  assert.deepEqual(methods, ['POST', 'PUT', 'PATCH', 'DELETE', 'GET', 'GET', 'GET', 'GET']);
});

test('an interrupted read cannot return a stale document or stale sign-out after the supervisor swaps daemon', async () => {
  for (const status of [200, 401]) {
    const old = deferred<Response>();
    let calls = 0;
    const h = fixture(async () => ++calls === 1 ? old.promise : new Response('new'));
    const read = h.request();
    h.daemonReads.suspend();
    h.daemonReads.resume();
    old.resolve(new Response('old', { status }));
    assert.equal(await (await read).text(), 'new');
    assert.equal(calls, 2);
  }
});

test('a held read respects cancellation, identity, origin and a maximum outage window', async () => {
  let calls = 0;
  const h = fixture(async () => { calls++; return new Response('unexpected'); });
  h.daemonReads.suspend();
  const ctl = new AbortController();
  const canceled = h.request('HEAD', ctl.signal);
  ctl.abort();
  await assert.rejects(canceled, { name: 'AbortError' });
  const stale = h.request();
  h.client.setToken('another-user');
  h.daemonReads.resume();
  await assert.rejects(stale, { name: 'AbortError' });
  h.daemonReads.suspend();
  const other = h.request();
  h.client.setBaseUrl('https://another.invalid');
  h.daemonReads.resume();
  await assert.rejects(other, { name: 'AbortError' });
  h.daemonReads.suspend();
  await assert.rejects(h.request(), /still starting/);
  assert.equal(calls, 0);
});
