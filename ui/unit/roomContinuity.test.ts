import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { fetchRoomTranscript, joinRoom, roomPrompt } from '../src/modules/rooms/room-client.ts';

const room = new URL('../src/modules/rooms/RoomPage.svelte', import.meta.url);
const credential = {room_id: 'r', member_id: 'me', token: 'test'};

test('a guest who already left cannot open a socket on a late join response', async () => {
  const request = deferred<unknown>();
  let connections = 0, remembered = 0;
  const s = componentFunctions(room, ['join'], {
    roomId: 'r', roomInvite: () => 'invite', name: 'Guest', joining: false, error: '',
    needsName: true, location: { origin: 'https://host.test' }, joinRoom: () => request.promise,
    rememberRoom: () => remembered++, attach: () => connections++, destroyed: false,
  });
  const joined = s.join();
  s.destroyed = true;
  request.resolve(credential);
  await joined;
  assert.equal(connections, 0);
  assert.equal(remembered, 1, 'the one-use invitation was consumed so preserve the credential for reopen');
});

test('an interrupted End room can be retried after a reconnect', async () => {
  let status!: (s: string) => void;
  const s = componentFunctions(room, ['attach', 'leave', 'endLabel'], {
    host: true, room: {}, client: null, roomId: 'r', finishing: false, waitingForRecap: false,
    connection: 'connected', recallRoom: () => ({credential}), receive() {}, send: () => true,
    recapPanel: null, confirmer: { ask: async () => true },
    RoomClient: class {
      constructor(_o: string, _c: unknown, _e: unknown, cb: typeof status) { status = cb; }
      connect() {}
    },
  });
  s.attach();
  await s.leave();
  assert.equal(s.finishing, true);
  status('disconnected');
  status('connected');
  assert.equal(s.finishing, false);
  assert.equal(s.endLabel(), 'End room…');
});

test('changing invitation role before generation finishes cannot surface the old invitation', async () => {
  const response = deferred<unknown>();
  const s = componentFunctions(room, ['makeInvite'], {
    roomId: 'r', inviteOpen: true, inviteRole: 'editor', inviting: false, copied: false,
    invitation: null, invitationRole: null, inviteError: '', inviteVersion: 0, aimInvite: (invite: unknown) => invite,
  }, { '../../lib/api/client': {api: {post: () => response.promise}} });
  const pending = s.makeInvite();
  await new Promise(resolve => setImmediate(resolve));
  s.inviteRole = 'viewer';
  response.resolve({ url: 'old' });
  await pending;
  assert.equal(s.invitation, null);
  assert.equal(s.inviting, false);
  await s.makeInvite();
  assert.equal(s.invitationRole, 'viewer');
});

test('a delayed copy of an old invitation cannot mark its replacement copied', async () => {
  const copy = deferred<void>();
  const s = componentFunctions(room, ['copyInvite'], {
    invitation: {url: 'old'}, copied: false, copyTextOrThrow: () => copy.promise, inviteError: '',
  });
  const pending = s.copyInvite();
  s.invitation = {url: 'new'};
  copy.resolve();
  await pending;
  assert.equal(s.copied, false);
  await s.copyInvite();
  assert.equal(s.copied, true);
});

for (const action of ['join', 'transcript', 'prompt refusal']) {
  test('request timeout covers a stalled ' + action + ' body after headers', async t => {
    t.mock.timers.enable({apis: ['setTimeout']});
    const reading = deferred<void>();
    let signal: AbortSignal | null | undefined;
    t.mock.method(globalThis, 'fetch', async (_: URL, init: RequestInit) => {
      signal = init.signal;
      return {
        ok: action !== 'prompt refusal', status: 409,
        json: () => new Promise((_, reject) => {
          signal?.addEventListener('abort', () => reject(Error('aborted')));
          reading.resolve();
        }),
      };
    });
    const origin = 'https://host.test';
    const result = (action === 'join' ? joinRoom(origin, 'r', 'invite', 'Guest') :
      action === 'transcript' ? fetchRoomTranscript(origin, credential) :
      roomPrompt(origin, credential, 1, 'hello', true)).catch(e => e);
    await reading.promise;
    t.mock.timers.tick(15001);
    assert.equal(signal?.aborted, true);
    assert.match(String(await result), /too long|timed out/);
  });
}

test('a reopened guest form can use its completed join without posting the single-use invite twice', async () => {
  let connections = 0;
  const s = componentFunctions(room, ['join'], {
    roomId: 'r', roomInvite: () => undefined, recallRoom: () => ({credential}), name: 'Guest', joining: false,
    needsName: true, error: '', joinRoom: assert.fail, attach: () => connections++, destroyed: false,
  });
  await s.join();
  assert.equal(connections, 1);
  assert.equal(s.needsName, false);
});

test('room reads honor caller cancellation while decoding a response body', async t => {
  const controller = new AbortController();
  const reading = deferred<void>();
  t.mock.method(globalThis, 'fetch', async (_: URL, init: RequestInit) => ({
    ok: true, json: () => new Promise((_, reject) => {
      init.signal?.addEventListener('abort', () => reject(Error('stopped')));
      reading.resolve();
    }),
  }));
  const result = fetchRoomTranscript('https://host.test', credential, {signal: controller.signal});
  await reading.promise;
  controller.abort(Error('pane closed'));
  await assert.rejects(result, /pane closed/);
});
