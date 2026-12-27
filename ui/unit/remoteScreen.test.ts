// Another Mac in Rooms: the words for each state, the tabs, and one open
// computer from connecting to leaving (modules/rooms/computers).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  afterClose, appChoices, appTabs, checklist, chordTab, comesBack, computerLine, ELSEWHERE, firstTarget, keyChord, NOTHING_REMEMBERED, offText, openChecks, overlaps,
  parseRemembered, reconnectWait, rememberShown, sameApps, screenTabs, statsLine,
} from '../src/modules/rooms/computers/model.ts';
import { deferred, loadSource } from './sourceHarness.ts';

type Line = Parameters<typeof computerLine>[0];
const ready = { allowed: true, state: 'ready', used_by: null, view_only: false, screens: 2 } as const;
const mac = (over: Partial<Line> = {}): Line => ({ name: 'Studio', state: 'online', detail: null, path: 'direct', control: { ...ready }, ...over });

test('every state of a computer has a line, and only what can open says Open', () => {
  const as = (state: string, more = {}): Line => mac({ control: { ...ready, state, ...more } as Line['control'] });
  const seen: [Line, string, string][] = [
    [mac(), 'ready', 'open'], [as('locked'), 'locked', 'open'], [as('no_app'), 'no_app', 'open'],
    [as('in_use', { used_by: 'Laptop' }), 'in_use', 'take_over'],
    [as('stopped'), 'stopped', 'again'], [as('no_capture'), 'no_capture', 'again'], [as('off'), 'off', 'again'],
    [as('ready', { allowed: false }), 'not_allowed', 'again'], [mac({ control: null }), 'update', 'again'],
    [mac({ state: 'offline', control: null }), 'offline', 'again'],
    [mac({ state: 'refused', control: null }), 'refused', 'add'], [mac({ state: 'identity_changed', control: null }), 'identity_changed', 'add'],
    [as('something_newer'), 'other', 'again'],
  ];
  for (const [c, key, action] of seen) {
    const line = computerLine(c);
    assert.deepEqual([line.key, line.action], [key, action]);
    assert.ok(line.label);
    if (action !== 'open' && key !== 'in_use') assert.ok(line.hint, `${key} says what to do`);
  }
  assert.equal(computerLine(as('in_use', { used_by: 'Laptop' })).label, 'In use by Laptop');
  assert.match(computerLine(mac({ control: null })).hint, /^Update Otto on Studio/);
  assert.match(computerLine(as('ready', { view_only: true })).hint, /look but not control/);
  assert.match(computerLine(mac({ state: 'offline', control: null })).hint, /“Change address…”/, 'the way out after a move');
  assert.equal(comesBack(ELSEWHERE), false);
});

const screen = (id: string, name: string, x: number, main = false) => ({ id, name, x, y: 0, width: 100, height: 100, main });

test('screens stand left to right, and two of one model are told apart', () => {
  assert.deepEqual(
    screenTabs([screen('screen:1', 'Built-in', 0, true), screen('screen:9', 'LG', 3000), screen('screen:2', 'LG', -2000), screen('screen:3', ' ', 5000)]),
    [{ id: 'screen:2', name: 'LG 1' }, { id: 'screen:1', name: 'Built-in' }, { id: 'screen:9', name: 'LG 2' }, { id: 'screen:3', name: 'Screen' }]);
});

test('an app on screen always has its tab; one that quit has none', () => {
  const apps = [{ id: 'app:a', name: 'A' }, { id: 'app:b', name: 'B' }];
  assert.deepEqual(appTabs(apps, ['app:gone', 'app:b'], 'screen:1').map((t) => t.id), ['app:b']);
  assert.deepEqual(appTabs(apps, ['app:b'], 'app:a').map((t) => t.id), ['app:b', 'app:a']);
});

test('shortcuts go round the tabs and never past the last', () => {
  const ids = ['a', 'b', 'c'];
  assert.equal(chordTab('next', ids, 'c'), 'a');
  assert.equal(chordTab('previous', ids, 'a'), 'c');
  assert.equal(chordTab('2', ids, 'a'), 'b');
  assert.equal(chordTab('9', ids, 'a'), null);
  assert.equal(chordTab('next', [], ''), null);
  const key = (code: string, more = {}) => ({ code, ctrlKey: true, altKey: true, metaKey: false, shiftKey: false, ...more });
  assert.equal(keyChord(key('ArrowLeft')), 'previous');
  assert.equal(keyChord(key('Digit3')), '3');
  assert.equal(keyChord(key('Escape')), 'leave');
  assert.equal(keyChord(key('ArrowLeft', { altKey: false })), null);
  assert.equal(keyChord(key('KeyF', { shiftKey: true })), null);
});

test('it opens on the last thing used, only while that is there', () => {
  const state = { screens: [screen('screen:1', 'Main', 0, true)], apps: [{ id: 'app:a', name: 'A' }] };
  assert.equal(firstTarget([{ id: 'app:a', name: 'A' }], state), 'app:a');
  assert.equal(firstTarget([{ id: 'screen:2', name: 'LG' }, { id: 'app:a', name: 'A' }], state), null);
  assert.equal(afterClose('app:a', ['screen:1', 'app:a'], state.screens), 'screen:1');
  assert.equal(afterClose('app:a', ['app:a', 'app:b'], []), 'app:b');
});

test('what is remembered survives a broken entry and holds three', () => {
  assert.deepEqual(parseRemembered('{oops'), NOTHING_REMEMBERED);
  assert.deepEqual(parseRemembered('{"recent":[{"id":1}],"sharpness":"huge","clipboard":false}'), { ...NOTHING_REMEMBERED, clipboard: false });
  const t = (id: string) => ({ id, name: id });
  assert.deepEqual(rememberShown([t('a'), t('b'), t('c')], t('b')).map((r) => r.id), ['b', 'a', 'c']);
  assert.deepEqual(rememberShown([t('a'), t('b'), t('c')], t('d')).map((r) => r.id), ['d', 'a', 'b']);
});

test('a toast in the corner is hidden only by a picture that reaches there', () => {
  const picture = { x: 0, y: 50, width: 800, height: 700 };
  assert.equal(overlaps({ x: 700, y: 600, width: 320, height: 80 }, picture), true);
  assert.equal(overlaps({ x: 800, y: 600, width: 320, height: 80 }, picture), false, 'it stands over the Side panel');
  assert.equal(overlaps({ x: 700, y: 600, width: 320, height: 0 }, picture), false);
});

test('the numbers and the checklist read as a person needs them', () => {
  assert.equal(statsLine({ fps: 59.7, delay_ms: 34.6 }, 'direct'), '60 fps · 35 ms · Direct');
  assert.equal(statsLine(null, null), '');
  assert.equal(reconnectWait(0), 1);
  assert.equal(reconnectWait(50), 30);
  const permissions = { capture: true, control: false, control_place: 'override' as const, stays_awake: false, network: null as boolean | null, locked: false, screens: 1, supported: true };
  const view = { enabled: true, apps: null, relock: true, app_running: true, permissions, reachable: true, restart_needed: true, stopped: false, session: null, changed_outside: false, no_keychain: false };
  assert.match(offText(view, true), /approve each Mac/);
  assert.match(offText({ ...view, changed_outside: true }, true), /something other than Otto changed these settings/);
  assert.match(offText({ ...view, changed_outside: true, no_keychain: true }, true), /Keychain/, 'the switch would not work now');
  const lines = checklist(view, true);
  assert.deepEqual(lines.map((l) => [l.id, l.done]), [['reach', false], ['capture', true], ['control', false], ['awake', false]]);
  assert.equal(lines[0].button, 'Restart Otto…');
  assert.match(lines[2].hint, /System & App Protection Override/);
  assert.match(checklist({ ...view, permissions: { ...permissions, control_place: 'accessibility' as const } }, true)[2].hint, /Accessibility/);
  // Quitting the app leaves Otto running, so another way is named.
  assert.match(checklist(view, false)[0].hint, /“Restart Otto…”/);
  assert.doesNotMatch(checklist(view, false)[0].hint, /[Qq]uit/);
  // Without the app nothing is known about macOS, so nothing is claimed.
  assert.deepEqual(checklist({ ...view, app_running: false }, false).map((l) => l.id), ['reach', 'app']);

  // What works without it is no step: it neither counts nor stays in the way.
  const all = { ...view, restart_needed: false, permissions: { ...permissions, control: true } };
  const steps = (v: typeof all): string[] => checklist(v, true).filter((l) => !l.done && !l.optional).map((l) => l.id);
  assert.deepEqual(steps(all), []);
  assert.deepEqual(openChecks(checklist(all, true)), [], 'only staying awake is left');
  const near = { ...all, permissions: { ...all.permissions, network: false } };
  assert.deepEqual(steps(near), []);
  assert.deepEqual(openChecks(checklist(near, true)).map((l) => l.id), ['network']);
  assert.deepEqual(openChecks(checklist({ ...near, permissions: { ...near.permissions, control: false } }, true)).map((l) => l.id), ['reach', 'capture', 'control', 'network', 'awake']);
  assert.equal(checklist({ ...near, permissions: { ...near.permissions, network: true } }, true).find((l) => l.id === 'network')?.done, true);
});

test('the chosen apps come first, one that is gone included, and the search finds by name or id', () => {
  const installed = [{ id: 'com.a', name: 'Alpha' }, { id: 'com.b', name: 'Beta' }, { id: 'org.z', name: 'Zed' }];
  assert.deepEqual(appChoices(installed, ['org.z', 'net.gone', 'com.b'], '').map((a) => a.name), ['Beta', 'net.gone', 'Zed', 'Alpha']);
  assert.deepEqual(appChoices(installed, [], ' ORG ').map((a) => a.id), ['org.z']);
  assert.deepEqual(appChoices(installed, ['net.gone'], 'gone').map((a) => a.id), ['net.gone']);
  assert.ok(sameApps(['a', 'b'], ['b', 'a']));
  assert.ok(sameApps(null, null));
  assert.ok(!sameApps(null, ['a']));
  assert.ok(!sameApps(['a'], ['a', 'b']));
});

test('the clipboard names the page where this macOS keeps the permission', () => {
  const { pressKeysPlace } = loadSource(new URL('../src/lib/clipboardHistory.ts', import.meta.url), { './desktop': { isDesktopApp: true } });
  assert.equal(pressKeysPlace({ control_place: 'override' }), 'System & App Protection Override');
  assert.equal(pressKeysPlace({ control_place: 'accessibility' }), 'Accessibility');
  assert.equal(pressKeysPlace(null), 'Accessibility');
});

test('what macOS asks the person here about has no deadline', async () => {
  const timers: number[] = [];
  const sent: [string, string, AbortSignal | null | undefined][] = [];
  const location = { port: '7700', origin: 'http://localhost:7700' };
  const client = loadSource(new URL('../src/lib/api/client.ts', import.meta.url), {
    '../stores/serviceHealth.svelte': { serviceHealth: { report() {} } },
    './lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
  }, {
    location,
    setTimeout: (_run: () => void, ms: number) => timers.push(ms),
    clearTimeout: () => {},
    fetch: async (url: string, init: RequestInit) => { sent.push([init.method ?? 'GET', url.split('/remote-work')[1], init.signal]); return new Response('{}'); },
  });
  const { remoteWorkApi: rw } = loadSource(new URL('../src/lib/api/remoteWork.ts', import.meta.url), { './client': client });
  await rw.host();
  assert.ok(timers.includes(client.READ_DEADLINE_MS), 'a read has one, so this test would see it');
  timers.length = sent.length = 0;
  await rw.setHost({ control_enabled: true });
  await rw.approve('p1', { control: true, commands: false });
  await rw.setClient('k1', { can_control: true });
  await rw.allowControl();
  assert.deepEqual(sent.map(([method, path]) => `${method} ${path}`),
    ['PUT /host', 'POST /host/pairings/p1/approve', 'PATCH /host/clients/k1', 'POST /host/control/allow']);
  assert.ok(sent.every(([, , signal]) => !signal));
  assert.deepEqual(timers.filter((ms) => ms >= 1000), []);
});

// ── One open computer ───────────────────────────────────────────────────────

const HOST = {
  kind: 'state', screens: [screen('screen:1', 'Main', 0, true), screen('screen:2', 'LG', -100)], apps: [{ id: 'app:a', name: 'A' }],
  showing: 'screen:1', width: 1, height: 1, locked: false, can_control: true, can_capture: true, paused: false, note: null, encoder: 'HEVC',
};
/** What each session says first: nothing is captured yet, and that is no news. */
const EMPTY = { ...HOST, showing: '', width: 0, height: 0 };
const flush = async (): Promise<void> => { for (let i = 0; i < 40; i++) await Promise.resolve(); };

/** Out of the module's own realm, for deepEqual. */
const plain = (v: unknown): unknown => JSON.parse(JSON.stringify(v));

function open(list: Line[] = [mac()], kept: object = {}) {
  const calls: unknown[][] = [];
  const timers: { run: () => void; ms: number }[] = [];
  const store = new Map([['otto.computer.c1', JSON.stringify(kept)]]);
  const clock = { now: 1_000_000 };
  const world = { list: list.map((c) => ({ id: 'c1', ...c })), refuse: '', view_only: false, opened: 0, hold: null as Promise<void> | null };
  const native = (name: string) => async (...args: unknown[]) => { calls.push([name, ...args]); };
  const mod = loadSource(new URL('../src/modules/rooms/computers/computers.svelte.ts', import.meta.url), {
    'lib/api/remoteWork': { remoteWorkApi: {
      computers: async () => world.list,
      openScreen: async (_id: string, takeOver: boolean) => {
        calls.push(['ask', takeOver]);
        await world.hold;
        if (world.refuse) throw new Error(world.refuse);
        return { session: `s${++world.opened}`, computer_id: 'c1', name: 'Studio', view_only: world.view_only };
      },
      closeScreen: async (_id: string, session: string) => { calls.push(['give back', session]); },
    } },
    'lib/desktop': { openPopout: async () => null },
    'lib/router.svelte': { router: { go() {} } },
    'lib/nativeScreen': { nativeScreen: {
      open: native('open'), show: native('show'), options: native('options'), close: native('close'), send: native('send'),
      snapshot: async () => 'data:picture',
    } },
  }, {
    localStorage: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v), removeItem: (k: string) => store.delete(k) },
    setTimeout: (run: () => void, ms: number) => { timers.push({ run, ms }); return timers.length; },
    clearTimeout: (n: number) => { if (timers[n - 1]) timers[n - 1].run = () => {}; },
    Date: { now: () => clock.now },
  }, { relative: true });
  const left: string[] = [];
  const room = new mod.OpenComputer('c1', () => ({ x: 1, y: 2, width: 3, height: 4 }), (c: string) => left.push(c));
  const named = (name: string) => calls.filter((c) => c[0] === name).map((c) => c.slice(1));
  const up = async (): Promise<void> => {
    await room.connect();
    room.hear(`s${world.opened}`, { kind: 'link', phase: 'connected', why: null });
    room.hear(`s${world.opened}`, EMPTY);
    room.hear(`s${world.opened}`, HOST);
  };
  return { room, world, named, timers, clock, left, up, store };
}

test('connecting places the view, sends the choices and shows the last thing used', async () => {
  const t = open([mac()], { recent: [{ id: 'screen:2', name: 'LG' }], sharpness: 'sharp' });
  const { room } = t;
  await room.connect();
  assert.deepEqual(plain(t.named('open')), [['s1', { x: 1, y: 2, width: 3, height: 4 }]]);
  assert.deepEqual(plain(t.named('options')[0][1]), { view_only: false, all_shortcuts: false, actual: false, max_side: 3840, clipboard: true });
  room.hear('s1', { kind: 'link', phase: 'connected', why: null });
  room.hear('s1', HOST);
  assert.equal(room.phase, 'live');
  assert.deepEqual(t.named('show'), [['s1', 'screen:2']]);
  assert.equal(room.tab, 'screen:2', 'the tab moves at once');
  room.hear('s1', { ...HOST, showing: 'screen:2' });
  assert.equal(t.named('show').length, 1, 'asked for once');
});

test('Stop there: asked once, refused, and then only a person asks', async () => {
  const t = open();
  await t.up();
  t.clock.now += 60_000;
  t.world.refuse = 'Stopped on Studio';
  t.world.list = [{ id: 'c1', ...mac({ control: { ...ready, state: 'stopped' } }) }];
  t.room.hear('s1', { kind: 'link', phase: 'ended', why: 'Stopped' });
  await flush();
  assert.equal(t.room.phase, 'closed');
  assert.equal(t.room.problem.key, 'stopped');
  assert.equal(t.named('ask').length, 2);
  assert.deepEqual(t.timers.filter((x) => x.ms >= 1000 && x.ms !== 4000), [], 'nothing asks again by itself');
  assert.deepEqual(t.named('give back'), [['s1']]);
  assert.equal(t.room.picture, 'data:picture', 'the last picture stays');
});

test('a Mac that went to sleep is asked again, later and later', async () => {
  const t = open();
  await t.up();
  t.clock.now += 60_000;
  t.world.refuse = 'It does not answer.';
  t.world.list = [{ id: 'c1', ...mac({ state: 'offline', control: null }) }];
  t.room.hear('s1', { kind: 'link', phase: 'ended', why: null });
  await flush();
  assert.equal(t.room.phase, 'waiting');
  assert.equal(t.timers.at(-1)!.ms, 1000);
  t.timers.at(-1)!.run();
  await flush();
  assert.equal(t.timers.at(-1)!.ms, 2000);
  t.world.refuse = '';
  t.timers.at(-1)!.run();
  await flush();
  t.room.hear('s2', { kind: 'link', phase: 'connected', why: null });
  t.room.hear('s2', EMPTY);
  assert.equal(t.room.phase, 'waiting', 'the last picture stays, dimmed, until there is a new one');
  assert.equal(t.room.picture, 'data:picture');
  t.room.hear('s2', HOST);
  assert.equal(t.room.phase, 'live');
});

test('a session starts with nothing to see: still connecting, and the last thing used is asked for', async () => {
  const t = open([mac()], { recent: [{ id: 'app:a', name: 'A' }] });
  await t.room.connect();
  t.room.hear('s1', { kind: 'link', phase: 'connected', why: null });
  t.room.hear('s1', { ...EMPTY, screens: [], apps: [] });
  assert.deepEqual([t.room.phase, t.room.blank], ['opening', '']);
  assert.deepEqual(t.named('show'), [], 'nobody knows yet what is there');
  t.room.hear('s1', EMPTY);
  assert.deepEqual([t.room.phase, t.room.blank, t.room.choices.length], ['opening', '', 0]);
  assert.deepEqual(t.named('show'), [['s1', 'app:a']]);
  t.room.hear('s1', { ...HOST, showing: 'app:a' });
  assert.deepEqual([t.room.phase, t.room.tab], ['live', 'app:a']);
});

test('no picture for a reason: the reason is shown, and only what helps is offered', async () => {
  const NONE = 'None of the apps you may use is open on that Mac.';
  const t = open();
  await t.room.connect();
  const say = (over: object): void => t.room.hear('s1', { ...EMPTY, ...over });
  const seen = (): unknown => plain([t.room.phase, t.room.blank, t.room.choices.map((a: { id: string }) => a.id), t.room.canUnlock]);
  say({ screens: [], note: NONE });
  assert.deepEqual(seen(), ['live', NONE, ['app:a'], false]);
  // Chosen, and its window is still opening: the words do not blink away.
  say({ screens: [], note: null });
  assert.deepEqual(seen(), ['live', NONE, ['app:a'], false]);
  say({ screens: [], showing: 'app:a' });
  assert.deepEqual(seen(), ['live', '', [], false]);
  // A limit to chosen apps shows no lock screen, so there is none to type into.
  say({ screens: [], locked: true, note: 'Locked there.' });
  assert.deepEqual(seen(), ['live', 'Locked there.', [], false]);
  say({ note: 'Allow Screen Recording there.' });
  assert.deepEqual(seen(), ['live', 'Allow Screen Recording there.', [], false]);
  say({ showing: 'screen:1', locked: true });
  assert.deepEqual(seen(), ['live', '', [], true]);
  t.room.setViewOnly(true);
  assert.equal(t.room.canUnlock, false);
});

test('opened in another window: this one says so and never takes it back by itself', async () => {
  const t = open();
  await t.up();
  t.clock.now += 60_000;
  t.room.hear('s1', { kind: 'link', phase: 'ended', why: 'Opened again.', code: 'replaced' });
  await flush();
  assert.deepEqual([t.room.phase, t.room.problem.key, t.room.problem.action], ['closed', 'replaced', 'here']);
  assert.equal(t.room.picture, 'data:picture');
  assert.deepEqual(t.named('give back'), [['s1']]);
  assert.equal(t.named('ask').length, 1);
  assert.deepEqual(t.timers.filter((x) => x.ms >= 1000 && x.ms !== 4000), []);
  // A person asks: the other window is told first, then this one connects.
  await t.room.bringHere();
  assert.ok(t.store.get('otto.computer.c1.move'));
  assert.equal(t.named('ask').length, 2);
  assert.equal(t.room.problem, null);
});

test('asked to give it up while it waits to connect again: the wait ends too', async () => {
  const t = open();
  await t.up();
  t.room.hear('s1', { kind: 'link', phase: 'ended', why: null });
  await flush();
  assert.equal(t.room.phase, 'waiting');
  await t.room.replaced();
  t.timers.at(-1)!.run();
  await flush();
  assert.equal(t.room.phase, 'closed');
  assert.equal(t.named('ask').length, 1);
});

test('a session that ends as soon as it begins is not asked for in a tight circle', async () => {
  const t = open();
  await t.up();
  t.room.hear('s1', { kind: 'link', phase: 'ended', why: null });
  await flush();
  assert.equal(t.named('ask').length, 1);
  assert.equal(t.timers.at(-1)!.ms, 1000);
});

test('a first connection that never comes says why instead of trying for ever', async () => {
  const t = open();
  await t.room.connect();
  t.room.hear('s1', { kind: 'link', phase: 'ended', why: 'No way between the two Macs.' });
  await flush();
  assert.equal(t.room.phase, 'closed');
  assert.equal(t.room.problem.hint, 'No way between the two Macs.');
  assert.equal(t.named('ask').length, 1);
});

test('a display that goes away: the main one and its sentence, nothing left waiting', async () => {
  const t = open();
  await t.up();
  t.room.show('screen:2');
  assert.equal(t.room.tab, 'screen:2');
  t.room.hear('s1', { ...HOST, screens: [HOST.screens[0]], note: 'LG was disconnected.' });
  assert.equal(t.room.tab, 'screen:1');
  assert.equal(t.room.note, 'LG was disconnected.');
  t.room.note = '';
  t.room.hear('s1', { ...HOST, screens: [HOST.screens[0]], note: 'LG was disconnected.' });
  assert.equal(t.room.note, '', 'read once, not said again');
});

test('view only also stops the clipboard, and the other Mac\'s limit can\'t be lifted here', async () => {
  const t = open();
  t.world.view_only = true;
  await t.up();
  t.room.hear('s1', { ...HOST, can_control: false });
  t.room.setViewOnly(false);
  const o = t.named('options').at(-1)![1] as { view_only: boolean; clipboard: boolean };
  assert.equal(o.view_only, true);
  assert.equal(o.clipboard, false);
  assert.equal(t.room.looking, true);
});

test('allowed there while it is open: control starts at once, without connecting again', async () => {
  const t = open();
  t.world.view_only = true;
  await t.room.connect();
  t.room.hear('s1', { kind: 'link', phase: 'connected', why: null, code: null });
  t.room.hear('s1', { ...HOST, can_control: false });
  const viewOnly = (): boolean => (t.named('options').at(-1)![1] as { view_only: boolean }).view_only;
  assert.deepEqual([t.room.barred, t.room.looking, viewOnly()], [true, true, true]);
  t.room.hear('s1', HOST);
  assert.deepEqual([t.room.barred, t.room.looking, viewOnly()], [false, false, false]);
  const sent = t.named('options').length;
  t.room.hear('s1', { ...HOST, paused: true });
  assert.equal(t.named('options').length, sent, 'only sent when it changed');
  t.room.hear('s1', { ...HOST, can_control: false });
  assert.deepEqual([t.room.barred, viewOnly()], [true, true]);
});

test('macOS here keeps Otto off the network: said while it tries, and then only a person goes on', async () => {
  const t = open();
  await t.room.connect();
  t.room.hear('s1', { kind: 'link', phase: 'connecting', why: null, code: 'network' });
  assert.deepEqual([t.room.phase, t.room.noNetwork], ['opening', true]);
  t.room.hear('s1', { kind: 'link', phase: 'connecting', why: null, code: null });
  assert.equal(t.room.noNetwork, false, 'a person allowed it');
  t.room.hear('s1', { kind: 'link', phase: 'connecting', why: null, code: 'network' });
  t.room.hear('s1', { kind: 'link', phase: 'ended', why: 'macOS keeps Otto off.', code: 'network' });
  await flush();
  assert.deepEqual([t.room.phase, t.room.problem.key, t.room.problem.action], ['closed', 'no_network', 'network']);
  assert.equal(t.named('ask').length, 1);
  assert.deepEqual(t.named('give back'), [['s1']]);
  await t.room.connect();
  assert.equal(t.room.noNetwork, false);
});

test('shortcuts that macOS here keeps back are not left ticked', async () => {
  const t = open([mac()], { allShortcuts: true });
  await t.up();
  t.room.hear('s1', { kind: 'grab', on: false });
  assert.deepEqual([t.room.kept.allShortcuts, t.room.noGrab], [false, true]);
  assert.equal((t.named('options').at(-1)![1] as { all_shortcuts: boolean }).all_shortcuts, false);
  t.room.noGrab = false;
  t.room.hear('s1', { kind: 'grab', on: false });
  assert.equal(t.room.noGrab, false, 'nobody asked for them now');
  t.room.set({ allShortcuts: true });
  t.room.hear('s1', { kind: 'grab', on: true });
  assert.deepEqual([t.room.kept.allShortcuts, t.room.noGrab], [true, false]);
});

test('the last app of a limit to chosen apps can\'t be closed into nothing', async () => {
  const t = open();
  await t.up();
  assert.deepEqual([t.room.closable, t.room.limited], [true, false]);
  t.room.hear('s1', { ...HOST, screens: [], showing: 'app:a' });
  assert.deepEqual([t.room.closable, t.room.limited], [false, true]);
  t.room.closeApp('app:a');
  assert.deepEqual([t.room.tab, t.named('show').length], ['app:a', 0]);
  t.room.hear('s1', { ...HOST, screens: [], apps: [{ id: 'app:a', name: 'A' }, { id: 'app:b', name: 'B' }], showing: 'app:a' });
  t.room.openApp('app:b');
  assert.equal(t.room.closable, true);
});

test('events of another session change nothing, and leaving gives everything back', async () => {
  const t = open();
  await t.up();
  t.room.hear('s9', { kind: 'link', phase: 'ended', why: null });
  assert.equal(t.room.phase, 'live');
  t.room.chord('leave');
  assert.deepEqual(t.left, ['leave']);
  t.room.leave();
  assert.deepEqual(t.named('close'), [['s1']]);
  assert.deepEqual(t.named('give back'), [['s1']]);
});

test('a window closed while it connects leaves no session behind', async () => {
  const t = open();
  const held = deferred<void>();
  t.world.hold = held.promise;
  const going = t.room.connect();
  t.room.leave();
  held.resolve();
  await going;
  assert.deepEqual(t.named('give back'), [['s1']]);
  assert.deepEqual(t.named('open'), [], 'no view was opened');
});
