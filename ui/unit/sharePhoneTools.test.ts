import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { createRemoteActionGuard, machineIdentityHeaders } from '../src/lib/remoteComputer.ts';
import { collectPendingLocalEdits } from '../src/lib/phone/mobileUx.ts';
import { createResumableUploadQueue } from '../src/lib/phone/uploadResumer.ts';

const share = new URL('../src/modules/share/SharePhoneTools.svelte', import.meta.url);
const machine = { machineId: 'laptop', origin: 'https://laptop.example', fingerprint: 'a'.repeat(64) };

test('share phone actions require separate sign-in and preserve drafts across a machine change', async () => {
  let owner: string | null = null;
  let identity = machine;
  let probes = 0;
  const writes: { headers: Record<string, string>; body: string }[] = [];
  const ctx = componentFunctions(share, ['checkOwner', 'verifyMachine', 'send', 'readPhoneWork', 'saveTriageDraft'], {
    ownerToken: 'owner', getToken: () => owner, actionGuard: createRemoteActionGuard(),
    hostOrigin: machine.origin, reconnectEpoch: 0, currentMachine: null,
    phoneApi: { identity: async () => { probes++; return identity; } },
    authedResponse: async (_url: string, req: typeof writes[number]) => {
      writes.push(req);
      return { json: async () => ({}) };
    },
    triageDrafts: { a: 'local' }, savedDrafts: {}, draftSaving: {}, triageNotice: '', triageBusyId: null,
    openBusy: false, uploadBusy: false, uploadItems: [], machineIdentityHeaders, loadErrorText: String,
  });
  const dec = { id: 'a', revision: '2' };
  await ctx.saveTriageDraft(dec, 'local');
  assert.equal(probes, 0);
  assert.equal(writes.length, 0);
  assert.equal(ctx.readPhoneWork().dirty, true);
  owner = 'owner';
  const save = ctx.saveTriageDraft(dec, 'local');
  assert.equal(ctx.readPhoneWork().saving, true);
  await ctx.saveTriageDraft(dec, 'local');
  await save;
  assert.equal(writes.length, 1);
  assert.deepEqual(writes[0].headers, machineIdentityHeaders(machine));
  assert.equal(ctx.readPhoneWork().saving, false);
  assert.equal(ctx.readPhoneWork().dirty, false);
  identity = { ...machine, fingerprint: 'b'.repeat(64) };
  ctx.triageDrafts.a = 'changed';
  await ctx.saveTriageDraft(dec, 'changed');
  assert.equal(writes.length, 1);
  assert.equal(ctx.readPhoneWork().dirty, true);
  assert.equal(ctx.reconnectEpoch, 1);
});

test('network transitions do not duplicate an outstanding upload chunk', async () => {
  const queue = createResumableUploadQueue(createRemoteActionGuard(machine));
  queue.enqueue({ id: 'file', fileName: 'sample', target: machine, data: new Uint8Array(8192), chunkSize: 4096 });
  let sends = 0;
  const send = async () => { sends++; return { ackedOffset: 4096 }; };
  const first = queue.resumeNextChunk('file', send);
  queue.handleNetworkSwitch();
  await queue.resumeNextChunk('file', send);
  assert.equal((await first).status, 'paused_network_switch');
  assert.equal(sends, 1);
  const next = await queue.resumeNextChunk('file', async ({ offset }) => {
    assert.equal(offset, 4096);
    return { ackedOffset: 8192 };
  });
  assert.equal(next.status, 'completed');
});

test('malformed local drafts and pending uploads cannot report a safe update', () => {
  const items = new Map([['otto_phone_draft:secret-id', '{broken'], ['otto_phone_upload:file', '{"status":"uploading"}']]);
  const rows = collectPendingLocalEdits({ storage: {
    length: items.size, key: i => [...items.keys()][i], getItem: key => items.get(key) ?? null,
  } });
  assert.equal(rows.length, 2);
  assert.ok(rows.every(row => !row.saved && !row.label.includes('secret-id')));
});
