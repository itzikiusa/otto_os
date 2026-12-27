// Starting a room, who its invitation reaches, what a connection check says,
// which screens of the room show and what its people can do.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { aimInvite, choiceLabel, connectionVerdict, reachLine, rememberReach } from '../src/modules/rooms/room-reach.ts';
import type { ConnectionFacts } from '../src/modules/rooms/room-reach.ts';
import type { RoomInvite } from '../src/lib/api/room-types.ts';
import { followTab, recentScreens, SESSION, visibleScreens } from '../src/modules/rooms/room-tabs.ts';

const file = (name: string) => new URL(`../src/modules/rooms/${name}.svelte`, import.meta.url);

/** Both addresses of one invitation, as a Mac on a network and in a tailnet answers. */
const both: RoomInvite = { invite: 'code', expires_at: '', url: 'https://lan/code', reach: 'network',
  choices: [{ reach: 'network', url: 'https://lan/code' }, { reach: 'tailscale', url: 'https://tail/code' }] };
/** This computer's memory, empty at the start of each test. */
function memory(t: { after(fn: () => void): void }) {
  const kept = new Map<string, string>(), before = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => { kept.set(k, v); } } });
  t.after(() => { if (before) Object.defineProperty(globalThis, 'localStorage', before); else Reflect.deleteProperty(globalThis, 'localStorage'); });
}

function sheet(over: Record<string, unknown> = {}) {
  const calls: string[] = [];
  const s = componentFunctions(file('StartRoomModal'), ['start', 'invite', 'copyAgain', 'pick'], {
    aimInvite, rememberReach, reachLine, announce() {},
    sessionId: undefined, name: ' Ada ', busy: false, error: '', created: null, opened: false, destroyed: false,
    invitation: null, inviteError: '', copied: false, copyFailed: false, loadErrorText: (e: Error) => e.message,
    baseUrl: () => 'http://otto', rememberRoom: () => calls.push('remember'),
    openHostedRoom: async (id: string) => { calls.push(`open ${id}`); },
    copyText: async (text: string) => { calls.push(`copy ${text}`); return true; },
    api: { post: async (path: string, body: unknown) => {
      calls.push(`${path} ${JSON.stringify(body)}`);
      return path.endsWith('/invites') ? { url: 'https://link', reach: 'network', choices: [{ reach: 'network', url: 'https://link' }] } : { room_id: 'r1' };
    } },
    ...over,
  });
  return { s, calls };
}

test('a room without a session starts, its view-only invitation is copied, then its window opens', async () => {
  const { s, calls } = sheet();
  await s.start();
  assert.deepEqual(calls, ['/rooms {"name":"Ada"}', 'remember', '/rooms/r1/invites {"role":"viewer"}', 'copy https://link', 'open r1']);
  assert.deepEqual([s.opened, s.copied, s.busy, s.error], [true, true, false, '']);
});

test('a room on a session uses the route of that session', async () => {
  const { s, calls } = sheet({ sessionId: 'a/b' });
  await s.start();
  assert.equal(calls[0], '/sessions/a%2Fb/room {"name":"Ada"}');
});

test('a refused invitation or copy never stops the room from opening', async () => {
  const refused = sheet();
  refused.s.api.post = async (path: string) => { if (path.endsWith('/invites')) throw new Error('No address'); return { room_id: 'r1' }; };
  await refused.s.start();
  assert.deepEqual([refused.s.opened, refused.s.inviteError, refused.s.invitation], [true, 'No address', null]);

  const uncopied = sheet({ copyText: async () => false });
  await uncopied.s.start();
  assert.deepEqual([uncopied.s.opened, uncopied.s.copied, uncopied.s.copyFailed], [true, false, false]);
  await uncopied.s.copyAgain();
  assert.equal(uncopied.s.copyFailed, true, 'only a pressed Copy reports the failure');
});

test('opening again after a failed window reuses the room and its invitation', async () => {
  const { s, calls } = sheet();
  const open = s.openHostedRoom;
  s.openHostedRoom = async () => { throw new Error('refused'); };
  await s.start();
  assert.equal(s.opened, false);
  s.openHostedRoom = open;
  await s.start();
  assert.equal(s.opened, true);
  assert.equal(calls.filter(c => c.startsWith('/rooms')).length, 2, 'one room and one invitation');
});

test('the local network comes first, until somebody picks Tailscale: then the next room starts with it', async t => {
  memory(t);
  const post = async (path: string) => path.endsWith('/invites') ? both : { room_id: 'r1' };
  const first = sheet();
  first.s.api.post = post;
  await first.s.start();
  assert.equal(first.s.invitation.url, 'https://lan/code');
  first.calls.length = 0;
  await first.s.pick('tailscale');
  assert.deepEqual([first.s.invitation.url, first.s.invitation.reach, first.s.copied], ['https://tail/code', 'tailscale', true]);
  assert.deepEqual(first.calls, ['copy https://tail/code'], 'the same invitation, copied again, and no new one');

  const next = sheet();
  next.s.api.post = post;
  await next.s.start();
  assert.deepEqual([next.s.invitation.url, next.calls.includes('copy https://tail/code')], ['https://tail/code', true]);
  await next.s.pick('network');
  assert.equal(aimInvite(both).reach, 'network', 'the last choice counts');
});

test('a remembered choice that is not offered changes nothing', t => {
  memory(t);
  rememberReach('tailscale');
  const own: RoomInvite = { ...both, url: 'https://rooms.test/code', reach: 'public', choices: [{ reach: 'public', url: 'https://rooms.test/code' }] };
  assert.equal(aimInvite(own), own);
  assert.equal(aimInvite(both).url, 'https://tail/code', 'and it is still remembered');
});

test('a copy that ends late never speaks for the link picked after it', async t => {
  memory(t);
  const answers: ((ok: boolean) => void)[] = [];
  const { s } = sheet({ invitation: both, copied: true, copyText: () => new Promise<boolean>(resolve => { answers.push(resolve); }) });
  const one = s.pick('tailscale'), two = s.pick('network');
  answers[1](true); await two;
  answers[0](false); await one;
  assert.deepEqual([s.invitation.url, s.copied, s.copyFailed], ['https://lan/code', true, false]);
});

test('in the room, picking changes the link, and copies it only when the old one was copied', t => {
  memory(t);
  let copies = 0;
  const s = componentFunctions(file('RoomPage'), ['pickReach'], { aimInvite, rememberReach, invitation: both, copied: false, copyInvite() { copies++; } });
  s.pickReach('tailscale');
  assert.deepEqual([s.invitation.url, copies], ['https://tail/code', 0]);
  s.copied = true;
  s.pickReach('network');
  assert.deepEqual([s.invitation.url, s.copied, copies], ['https://lan/code', false, 1]);
});

const facts = (over: Partial<ConnectionFacts> = {}): ConnectionFacts =>
  ({ reaches: ['network'], lookup: false, relayConfigured: false, relayOnly: false, outside: false, relay: false, ...over });

test('a connection check says whether voice and screens work, and what to change', () => {
  const says = (over: Partial<ConnectionFacts>, tone: string, words: RegExp) => {
    const v = connectionVerdict(facts(over));
    assert.equal(v.tone, tone, v.text);
    assert.match(v.text, words);
  };
  says({ relayConfigured: true, relay: true, outside: true }, 'good', /other networks/);
  says({ relayConfigured: true, relay: true, relayOnly: true }, 'good', /will work/);
  says({ relayConfigured: true, relayOnly: true }, 'bad', /doesn’t answer.*address and secret/);
  says({ relayOnly: true }, 'bad', /none is set/);
  says({ relayWithoutSecret: true, outside: true }, 'partly', /secret is missing/);
  says({ relayWithoutSecret: true, relayOnly: true }, 'bad', /secret is missing/);
  says({ relayConfigured: true, outside: true }, 'partly', /relay server doesn’t answer/);
  says({ lookup: true, outside: true }, 'good', /most people/);
  says({ lookup: true }, 'partly', /STUN server doesn’t answer/);
  says({ reaches: ['public'] }, 'partly', /add a relay server/);
  says({ reaches: ['tailscale'] }, 'good', /for people in your Tailscale network/);
  says({ reaches: ['network'] }, 'good', /for people on your own network\.$/);
  says({ reaches: ['network', 'tailscale'] }, 'good', /your own network or in your Tailscale/);
});

test('each reach has its own line', () => {
  assert.equal(reachLine('this_mac'), 'Only this Mac can open this link.');
  for (const words of [reachLine, choiceLabel]) assert.equal(new Set((['public', 'tailscale', 'network', 'this_mac'] as const).map(words)).size, 4);
});

test('Check connection tries the saved servers and names a missing secret', async () => {
  const tried: unknown[] = [];
  const answer = { addresses: [{ origin: 'https://100.64.0.1:7701', reach: 'tailscale' }], ice_servers: [{ urls: ['stun:look.test'] }], relay_configured: false, relay_only: false };
  const saved = { turn_urls: ['turn:relay.test'] };
  const s = componentFunctions(file('RoomSettingsModal'), ['check'], {
    checking: false, checkError: '', checked: null, saved, RTCPeerConnection: class {}, loadErrorText: (e: Error) => e.message, connectionVerdict,
    api: { get: async (path: string) => { tried.push(path); return answer; } },
  }, { './room-media': { findRoutes: async (c: unknown) => { tried.push(c); return { outside: true, relay: false }; } } });
  await s.check();
  assert.deepEqual(JSON.parse(JSON.stringify(tried)), ['/room-settings/check', { iceServers: answer.ice_servers, iceTransportPolicy: 'all' }]);
  assert.equal(s.checked.of, saved, 'the answer belongs to the saved version it was made with');
  assert.match(s.checked.verdict.text, /secret is missing/);
  assert.equal(s.checking, false);
  s.api.get = async () => { throw new Error('offline'); };
  await s.check();
  assert.deepEqual([s.checkError, s.checked, s.checking], ['Couldn’t check the connection. offline', null, false]);
});

test('an empty address is saved as “no address of my own”', async () => {
  let sent: { public_origin?: string } = {};
  const s = componentFunctions(file('RoomSettingsModal'), ['save'], {
    busy: false, error: '', owed: false, origin: '  ', stun: '', turn: '', relayOnly: false, secret: '', clearSecret: false,
    api: { put: async (_: string, body: typeof sent) => { sent = body; } }, onclose() {}, loadErrorText: String,
  });
  await s.save();
  assert.equal(sent.public_origin, '');
  assert.equal(s.error, '');
});

const screen = (id: string, member_id: string) => ({ id, member_id });
const watching = { session: true, me: 'me', typing: false };

test('a new screen opens over a session you watch, and never over one you type in', () => {
  const screens = [screen('a', 'ann')];
  assert.equal(followTab(SESSION, [], screens, watching), 'a');
  assert.equal(followTab(SESSION, [], screens, { ...watching, typing: true }), SESSION);
  assert.equal(followTab(SESSION, ['a'], screens, watching), SESSION, 'a screen you left does not come back by itself');
  assert.equal(followTab(SESSION, [], [screen('mine', 'me')], watching), SESSION, 'your own screen does not cover the session');
});

test('the screen you chose stays, and an ended one gives way', () => {
  const both = [screen('a', 'ann'), screen('b', 'bob')];
  assert.equal(followTab('a', ['a'], both, watching), 'a');
  assert.equal(followTab('a', ['a', 'b'], [both[1]], watching), 'b');
  assert.equal(followTab('a', ['a'], [], watching), SESSION);
});

test('a room without a session shows whichever screen there is', () => {
  const room = { ...watching, session: false };
  assert.equal(followTab(SESSION, [], [screen('mine', 'me')], room), 'mine');
  assert.equal(followTab('mine', ['mine'], [screen('mine', 'me'), screen('a', 'ann')], room), 'mine');
  assert.equal(followTab(SESSION, [], [screen('a', 'ann'), screen('mine', 'me')], room), 'a');
  assert.equal(followTab('a', ['a'], [], room), SESSION);
});

test('side by side shows the two screens looked at last, in the order of their tabs', () => {
  const all = [screen('a', 'ann'), screen('b', 'bob'), screen('c', 'cat')];
  let recent = recentScreens([], 'c', all, 'me');
  recent = recentScreens(recent, 'a', all, 'me');
  assert.deepEqual(visibleScreens('a', recent, all, true), ['a', 'c']);
  assert.deepEqual(visibleScreens('a', recent, all, false), ['a']);
  assert.deepEqual(visibleScreens(SESSION, recentScreens(recent, SESSION, all, 'me'), all, true), [], 'the session is never shared with a screen');
  recent = recentScreens(recent, 'b', all, 'me');
  assert.deepEqual(visibleScreens('b', recent, all, true), ['a', 'b'], 'the screen that was open stays next to the new one');
});

test('a new screen joins a lone one and never pushes away one that is on view', () => {
  const one = [screen('a', 'ann')], two = [...one, screen('b', 'bob')], three = [...two, screen('c', 'cat')];
  const alone = recentScreens([], 'a', one, 'me');
  assert.deepEqual(visibleScreens('a', alone, one, true), ['a']);
  const both = recentScreens(alone, 'a', two, 'me');
  assert.deepEqual(visibleScreens('a', both, two, true), ['a', 'b']);
  assert.deepEqual(visibleScreens('a', recentScreens(both, 'a', three, 'me'), three, true), ['a', 'b']);
  // Several you have not looked at: the newest of someone else, your own last.
  assert.deepEqual(recentScreens([], 'a', [...three, screen('mine', 'me')], 'me'), ['a', 'c', 'b', 'mine']);
});

test('when the open screen ends, the one next to it takes its place', () => {
  const left = [screen('b', 'bob'), screen('c', 'cat')];
  assert.equal(followTab('a', ['a', 'b', 'c'], left, { ...watching, beside: 'b' }), 'b');
  assert.equal(followTab('a', ['a', 'b', 'c'], left, watching), 'c');
  assert.equal(followTab(SESSION, ['b', 'c'], left, { ...watching, beside: 'b' }), SESSION, 'a session you chose stays');
  assert.deepEqual(visibleScreens('b', recentScreens(['a', 'b', 'c'], 'b', left, 'me'), left, true), ['b', 'c']);
});

test('people in a room without a session are hosts and guests, and removing one names no terminal', async () => {
  const guest = { id: 'g', name: 'Bob', role: 'editor', admission: 'admitted' };
  const asked: string[] = [], decided: unknown[] = [];
  const s = componentFunctions(file('RoomParticipants'), ['standing', 'remove'], {
    terminal: false, disabled: false, destroyed: false, room: { room_id: 'r' }, busyMembers: new Set<string>(),
    confirmer: { ask: async (text: string) => { asked.push(text); return true; } }, decide: (_: unknown, action: unknown) => { decided.push(action); },
  });
  assert.deepEqual([s.standing(guest), s.standing({ ...guest, role: 'viewer' }), s.standing({ ...guest, role: 'host' }), s.standing({ ...guest, admission: 'pending' })],
    ['Guest', 'Guest', 'Host', 'Waiting for admission']);
  await s.remove(guest);
  assert.equal(asked[0], 'Bob will lose access to the chat, voice and shared screens immediately.');
  s.terminal = true;
  assert.deepEqual([s.standing(guest), s.standing({ ...guest, role: 'viewer' })], ['May be granted control', 'View only']);
  await s.remove(guest);
  assert.match(asked[1], /lose access to the terminal, chat/);
  assert.equal(decided.length, 2);
});
