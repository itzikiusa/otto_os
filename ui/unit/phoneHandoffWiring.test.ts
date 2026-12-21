import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource, deferred } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import * as phonePair from '../src/lib/phonePair.ts';
import { machineIdentityHeaders } from '../src/lib/remoteComputer.ts';

const machine = { machineId: 'ts:mac:7700', origin: 'https://mac.ts.net', fingerprint: 'ab'.repeat(32) };
const binding = { machineId: machine.machineId, workspaceId: 'W1', entityKind: 'thread', entityId: 'T1', revision: '2' } as const;
const next = 'threads/T1';

function transport() {
  const writes: { path: string; headers: Record<string, string>; body: unknown }[] = [];
  const { phoneApi } = loadSource(new URL('../src/lib/api/phone.ts', import.meta.url), {
    '../phonePair': phonePair, '../remoteComputer': { machineIdentityHeaders },
    './client': {
      api: { get: async () => ({ machine_id: machine.machineId, origin: machine.origin, fingerprint: machine.fingerprint }) },
      authedResponse: async (path: string, init: { headers: Record<string, string>; body?: string }) => {
        writes.push({ path, headers: init.headers, body: init.body && JSON.parse(init.body) });
        return { json: async () => ({ route: next, handoff_id: 'H1' }) };
      },
    },
  });
  return { phoneApi, writes };
}

test('pair creation and decisions pin the selected machine and serialize only allowed fields', async () => {
  const { phoneApi, writes } = transport();
  const selected = await phoneApi.identity(machine.origin);
  const extra = { ...binding, handoffId: 'old', text: 'private draft', name: 'private phone' };
  await phoneApi.createPairing(next, selected, extra);
  await phoneApi.createPairing(null, selected);
  await phoneApi.approve('p/1', selected, 'Work phone');
  await phoneApi.approve('p2', selected);
  await phoneApi.deny('p3', selected);
  const fresh = await phoneApi.createHandoff(next, selected, binding);
  assert.equal(fresh.handoffId, 'H1');
  const wire = { machine_id: machine.machineId, workspace_id: 'W1', entity_kind: 'thread', entity_id: 'T1', revision: '2' };
  assert.deepEqual(writes.map(w => w.body), [{ next, handoff: wire }, { next: null }, { name: 'Work phone' }, undefined, undefined, { binding: wire }]);
  assert.deepEqual(writes.map(w => w.path), ['/phone/pairings', '/phone/pairings', '/phone/pairings/p%2F1/approve',
    '/phone/pairings/p2/approve', '/phone/pairings/p3/deny', '/phone/handoffs']);
  for (const w of writes) assert.deepEqual(w.headers, machineIdentityHeaders(machine));
});

test('machine, route and entity mismatches fail before a pairing request', async () => {
  const { phoneApi, writes } = transport();
  await assert.rejects(phoneApi.identity('https://different.ts.net'));
  assert.throws(() => phoneApi.createPairing('threads/T2', machine, binding));
  assert.throws(() => phoneApi.createPairing('threads/T1', { ...machine, machineId: 'other' }, binding));
  assert.throws(() => phoneApi.createPairing('threads/T1', machine, { ...binding, revision: '..' }));
  assert.equal(writes.length, 0);
});

test('task binding requires an owned, loaded turn or runtime revision', async () => {
  const auth = { me: { id: 'user' } };
  const { phoneTask } = loadSource(new URL('../src/lib/phoneTask.ts', import.meta.url), {
    './stores/auth.svelte': { auth }, './phonePair': phonePair,
    './stores/workspace.svelte': {
      ws: { getAnySession: (id: string) => id === 'T1' ? null : { created_by: 'user', workspace_id: 'W2' } },
    },
    './stores/transcript.svelte': { transcript: { peek: (id: string) => id === 'S1' ? { turns: [{ id: '4:a' }] } : null } },
    './api/client': {
      api: { get: async () => ({ id: 'T1', created_by: 'user', workspace_id: 'W1', last_sequence: 2 }) },
    },
  });
  assert.deepEqual(await phoneTask(next, machine.machineId), binding);
  assert.deepEqual(await phoneTask('agents/S1', machine.machineId), {
    machineId: machine.machineId, workspaceId: 'W2', entityKind: 'session', entityId: 'S1', revision: '4:a',
  });
  assert.equal(await phoneTask('agents/no-turn', machine.machineId), null);
  auth.me.id = 'other';
  assert.equal(await phoneTask(next, machine.machineId), null);
  assert.equal(await phoneTask('agents/S1', machine.machineId), null);
});

test('the sheet preserves the task on first pairing and submits a cleaned approval name once', async () => {
  const { phoneApi, writes } = transport();
  const gate = deferred<void>();
  const ctx = componentFunctions(new URL('../src/lib/components/PhoneHandoffModal.svelte', import.meta.url),
    ['load', 'createCode', 'decide'], {
      loading: false, loadError: '', status: null, deviceCount: 0, next, closed: false, machine: null,
      phoneTask: async () => binding, handoff: null, creating: false, createError: '', mode: 'pair',
      view: null, pairing: null, deciding: false, onpaired: undefined, ApiError: Error, loadErrorText: String,
      toasts: { success() {}, error() { assert.fail('unexpected failure'); } },
      nameCheck: phonePair.validateApprovalDeviceName('  Work\u0000 phone  '),
      phoneApi: {
        ...phoneApi, status: async () => ({ serving: { url: machine.origin } }), devices: async () => [],
        createPairing: async (...args: unknown[]) => { await phoneApi.createPairing(...args); return { id: 'pair' }; },
        approve: async (...args: unknown[]) => { await gate.promise; return phoneApi.approve(...args); },
      },
    });
  await ctx.load();
  await new Promise(r => setImmediate(r));
  assert.equal(ctx.pairing.id, 'pair');
  assert.equal(writes.length, 1);
  assert.deepEqual(ctx.handoff, binding);
  const approval = ctx.decide(true);
  await ctx.decide(true);
  await ctx.decide(false);
  await ctx.createCode();
  assert.equal(writes.length, 1);
  gate.resolve();
  await approval;
  assert.equal(writes.length, 2);
  assert.deepEqual(writes[1].body, { name: 'Work phone' });
});

test('desktop handoff lookup encodes only the requested entity, tolerates missing older endpoints and surfaces errors', async () => {
  let status = 0;
  const paths: string[] = [];
  const { phoneApi } = loadSource(new URL('../src/lib/api/phone.ts', import.meta.url), {
    '../phonePair': phonePair, '../remoteComputer': { machineIdentityHeaders },
    './client': { api: { bg: { get: async (path: string) => {
      paths.push(path);
      if (status) throw Object.assign(new Error('Cannot check handoff'), { status });
      return { handoff_id: 'H1' };
    } } } },
  });
  const query = { entity_kind: 'thread', entity_id: 't1', revision: 'turn:42', draft: 'do not include' };
  assert.equal((await phoneApi.handoffByEntity(query)).handoff_id, 'H1');
  assert.equal(paths[0], '/phone/handoffs/by-entity?entity_kind=thread&entity_id=t1&revision=turn%3A42');
  status = 404;
  assert.equal(await phoneApi.handoffByEntity(query), null);
  status = 403;
  await assert.rejects(phoneApi.handoffByEntity(query), /Cannot check handoff/);
});
