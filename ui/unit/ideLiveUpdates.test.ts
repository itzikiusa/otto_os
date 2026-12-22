// The IDE page follows changes made elsewhere (live updates, audit rows B/I1-I7):
// quiet reads that keep what is shown, one read at a time, and catching up later.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';

const ideUrl = (rel: string) => new URL(`../src/modules/ide/${rel}`, import.meta.url);
const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v)) as T;
const settle = () => new Promise((r) => setTimeout(r, 0));
class ApiError extends Error { status: number; constructor(status: number) { super(String(status)); this.status = status; } }

// -- I1: an unedited file on screen --------------------------------------------
type Tab = { path: string; sha256?: string; savedContent: string; loading: boolean; error: string | null; dirty?: boolean; crashRecovery?: unknown };
function cleanTabs(over: Record<string, unknown> = {}, poll: unknown = { pollWhileVisible: () => ({ stop() {}, now() {} }) }, globals: Record<string, unknown> = {}) {
  const asked: string[] = [], reloaded: string[] = [], leases: { roots: string[]; files?: string[] }[] = [];
  let follow: (files: string[]) => string[] = (files) => files;
  let answer: () => Promise<unknown> = async () => ({ notModified: true });
  const mod = loadSource(ideUrl('store/ideCleanTabWatch.ts'), {
    '../../../lib/api/client': { ApiError, api: { getConditional: async (url: string, tag: string) => { asked.push(`${new URLSearchParams(url.split('?')[1]).get('path')} ${tag}`); return answer(); }, bg: { post: async (_url: string, body: { roots: string[]; files?: string[] }) => { leases.push(plain(body)); return { watched: body.roots, files: follow(body.files ?? []) }; } } } },
    '../../../lib/id': { newId: () => 'w1' },
    './ideTreeLive': { LEASE_HEARTBEAT_MS: 60_000 },
    '../../../lib/poll': poll,
    '../shell/ideProjectHelpers': { findContainingRoot: () => null },
  }, globals);
  const tab = (path: string, extra: Partial<Tab> = {}): Tab => ({ path, sha256: 'S0', savedContent: 'old', loading: false, error: null, ...extra });
  const tabs = [tab('/p/a.txt'), tab('/p/b.txt'), tab('/p/c.txt')];
  const live = new Map<string, string>();
  const host = {
    tabs, activePath: '/p/a.txt', splitPath: null as string | null, collabIsGuest: false,
    target: { kind: 'local', root: '/p' }, projectRoots: [],
    getBuffer: (p: string) => live.get(p) ?? 'old',
    targetQuery: (x: Record<string, string>) => new URLSearchParams(x).toString(),
    ...over,
  };
  const watch = new mod.IdeCleanTabWatch();
  const check = () => watch.check(host, async (p: string) => { reloaded.push(p); }, new AbortController().signal);
  return { host, tabs, live, asked, reloaded, leases, watch, check, answer: (f: () => Promise<unknown>) => { answer = f; }, follow: (f: typeof follow) => { follow = f; } };
}

test('I1: only the files on screen are asked for, by the hash they hold', async () => {
  const c = cleanTabs({ splitPath: '/p/b.txt' });
  await c.check();
  assert.deepEqual(c.asked.sort(), ['/p/a.txt "S0"', '/p/b.txt "S0"']);
  assert.deepEqual(c.reloaded, [], 'unchanged on disk: nothing is touched');
});

test('I1: a file the project watcher follows is not polled; any other one is', async () => {
  const c = cleanTabs({ projectRoots: [{ path: '/p' }] });
  await c.check();
  assert.deepEqual(c.leases, [{ client_id: 'w1', roots: ['/p'], dirs: [], files: ['/p/a.txt'] }]);
  assert.equal(c.watch.cadence(c.host), 60_000, 'only the lease heartbeat');
  await c.check();
  assert.equal(c.leases.length, 1, 'the same files are not announced again at once');
  c.host.activePath = '/p/b.txt';
  assert.equal(c.watch.cadence(c.host), 5_000, 'a file the daemon does not know yet');
  c.follow(() => []);
  await c.check();
  assert.equal(c.leases.length, 2);
  assert.equal(c.watch.cadence(c.host), 5_000, 'outside the project, a broad root, an older daemon');
  c.host.target = { kind: 'ssh', root: '/p' };
  await c.check();
  assert.deepEqual(c.leases[2].roots, [], 'a remote project releases the lease');
  assert.equal(c.watch.cadence(c.host), 30_000);
});

test('I1: a changed file is loaded again; unsaved edits and unreadable tabs are left alone', async () => {
  const c = cleanTabs();
  c.answer(async () => ({ notModified: false, etag: '"S1"', data: { sha256: 'S1' } }));
  await c.check();
  assert.deepEqual(c.reloaded, ['/p/a.txt']);
  c.live.set('/p/a.txt', 'typed');
  await c.check();
  c.live.clear(); c.tabs[0].crashRecovery = {}; await c.check();
  c.tabs[0].crashRecovery = null; c.tabs[0].loading = true; await c.check();
  c.tabs[0].loading = false; c.tabs[0].sha256 = undefined; await c.check();
  assert.equal(c.asked.length, 1);
});

test('I1: keystrokes typed while the check was running win', async () => {
  const c = cleanTabs();
  const read = deferred<unknown>();
  c.answer(() => read.promise);
  const done = c.check();
  c.live.set('/p/a.txt', 'typed');
  read.resolve({ notModified: false, etag: '"S1"', data: { sha256: 'S1' } });
  await done;
  assert.deepEqual(c.reloaded, []);
});

test('I1: a deleted file closes after two misses (a save replaces a file in two steps); a failed read asks for a slower retry', async () => {
  const c = cleanTabs();
  c.answer(async () => { throw new ApiError(404); });
  await c.check();
  assert.deepEqual(c.reloaded, []);
  await c.check();
  assert.deepEqual(c.reloaded, ['/p/a.txt'], 'the reload sees the 404 and closes the tab');
  const down = cleanTabs();
  down.answer(async () => { throw new Error('offline'); });
  assert.equal(await down.check(), false, 'false makes the poller back off');
  assert.deepEqual(down.reloaded, []);
});

/** The real `lib/poll` on fake timers, in a window that can lose focus. */
function realPoll() {
  let now = 1_000_000, seq = 0, focused = true;
  const pending = new Map<number, { fn: () => void; ms: number }>();
  const listeners = new Map<string, () => void>();
  const Date = { now: () => now };
  const poll = loadSource(new URL('../src/lib/poll.ts', import.meta.url), {
    svelte: { untrack: <T>(fn: () => T) => fn() },
    './api/lane': loadSource(new URL('../src/lib/api/lane.ts', import.meta.url), {}),
  }, {
    Date, Math: Object.assign(Object.create(Math), { random: () => 0.5 }),
    setTimeout: (fn: () => void, ms: number) => { pending.set(++seq, { fn, ms }); return seq; },
    clearTimeout: (id: number) => { pending.delete(id); },
    window: { addEventListener: (name: string, fn: () => void) => listeners.set(name, fn) },
    document: { visibilityState: 'visible', hasFocus: () => focused, addEventListener() {}, removeEventListener() {} },
  });
  return {
    poll, Date,
    blur: () => { focused = false; listeners.get('blur')!(); },
    advance: (ms: number) => { now += ms; },
    waits: () => [...pending.values()].map((t) => t.ms),
    fire: async () => { const due = [...pending.values()]; pending.clear(); for (const t of due) { now += t.ms; t.fn(); } await settle(); },
  };
}

test('I1: the lease heartbeat keeps its pace in a window that lost focus, and after failed reads', async () => {
  const clock = realPoll();
  const c = cleanTabs({ projectRoots: [{ path: '/p' }] }, clock.poll, { Date: clock.Date });
  const poller = c.watch.start(c.host, async () => {});
  await settle();
  assert.equal(c.leases.length, 1);
  clock.blur(); clock.advance(30_000);
  await clock.fire();
  assert.deepEqual(clock.waits(), [60_000], 'the daemon forgets a lease after 3 minutes');
  assert.equal(c.leases.length, 2);
  c.answer(async () => { throw new Error('offline'); });
  await clock.fire(); await clock.fire();
  assert.deepEqual(clock.waits(), [60_000]);
  c.follow(() => []); c.answer(async () => ({ notModified: true }));
  await clock.fire(); await clock.fire();
  assert.deepEqual(clock.waits(), [20_000], 'a file that is polled still slows down out of focus');
  poller.stop();
});

test('I1: a resync renews the lease at once (the daemon may have restarted and forgotten it)', async () => {
  const clock = realPoll();
  const c = cleanTabs({ projectRoots: [{ path: '/p' }] }, clock.poll, { Date: clock.Date });
  const poller = c.watch.start(c.host, async () => {});
  await settle();
  clock.advance(5_000);
  poller.now({ background: true }); await settle();
  assert.equal(c.leases.length, 1, 'focus alone does not post it again');
  poller.resync(); await settle();
  assert.equal(c.leases.length, 2);
  assert.deepEqual(c.leases[1].files, ['/p/a.txt']);
  poller.stop();
  assert.deepEqual(c.leases[2].roots, [], 'and it is still released at the end');
});

test('I1: the project tree beats at the same pace out of focus', async () => {
  const clock = realPoll();
  const { LEASE_BEAT } = loadSource(ideUrl('store/ideTreeLive.ts'), { '../../../lib/api/client': { api: {} }, '../../../lib/id': { newId: () => 't1' } });
  let beats = 0;
  const poller = clock.poll.pollWhileVisible(() => { beats++; }, LEASE_BEAT);
  clock.blur(); clock.advance(30_000);
  await clock.fire(); await clock.fire();
  assert.equal(beats, 2);
  assert.deepEqual(clock.waits(), [60_000]);
  poller.stop();
});

// -- I2: runs started in another window ------------------------------------------
function services() {
  const streams: { url: string; signal: AbortSignal; send: (raw: string) => void; end: () => void }[] = [];
  const timers: { fn: () => void; ms: number }[] = [];
  const mod = loadSource(ideUrl('services/ideServicesLive.svelte.ts'), {
    '../../../lib/loadError': { loadErrorText: String },
    '../../../lib/safeJson.ts': { safeJsonParse: (raw: string) => JSON.parse(raw) },
    '../store/ideTypes': { streamIdeSse: (url: string, _h: unknown, signal: AbortSignal, onData: (raw: string) => void) => {
      const d = deferred<void>();
      streams.push({ url, signal, send: onData, end: () => d.resolve() });
      return d.promise;
    } },
  }, {
    $state: Object.assign((v: unknown) => v, { raw: (v: unknown) => v }),
    setTimeout: (fn: () => void, ms: number) => { timers.push({ fn, ms }); return timers.length; },
    clearTimeout: (id: number) => { if (timers[id - 1]) timers[id - 1].fn = () => {}; },
  });
  return { live: mod.ideServicesLive, streams, timers };
}

test('I2: two panels share one stream and it ends with the last of them', () => {
  const { live, streams } = services();
  const a = live.follow('root=1'), b = live.follow('root=1');
  assert.equal(streams.length, 1);
  a(); a();
  assert.equal(streams[0].signal.aborted, false, 'the other panel still follows');
  b();
  assert.equal(streams[0].signal.aborted, true);
});

test('I2: a dropped stream comes back by itself and keeps the list meanwhile', async () => {
  const { live, streams, timers } = services();
  live.follow('root=1');
  streams[0].send(JSON.stringify({ runs: [{ id: 'r1', status: 'running' }] }));
  streams[0].end(); await settle();
  assert.deepEqual(plain(live.runs.map((r: { id: string }) => r.id)), ['r1']);
  assert.equal(live.error, null, 'one drop is not worth a message');
  timers.at(-1)!.fn();
  assert.equal(streams.length, 2);
  assert.equal(live.loading, false, 'no loading state for a reconnect');
  streams[1].end(); await settle();
  assert.notEqual(live.error, null, 'still down: say so');
  assert.ok(timers.at(-1)!.ms > timers[0].ms, 'and wait longer');
  timers.at(-1)!.fn();
  streams[2].send(JSON.stringify({ runs: [] }));
  assert.equal(live.error, null);
});

// -- I4: configurations, SDKs and plugins changed in another window ----------------
function envController(api: Record<string, unknown>) {
  return loadSource(ideUrl('store/ideDebugAndEnvController.ts'), {
    '../../../lib/api/client': { api, ApiError },
    '../../../lib/idePreferences.svelte': { idePreferences: { current: {} } },
    '../../../lib/stores/auth.svelte': { auth: {} },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/confirm.svelte': { confirmer: {} },
    '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: {} },
    '../../../lib/storage': { lsGet: () => null, lsSet() {} },
    '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({}) },
    '../../../lib/components/cm-ide-drafts': {},
    svelte: { tick: async () => {} },
  }, {}, { relative: true });
}
const envHost = () => ({
  target: { kind: 'local', root: '/ws' }, targetQuery: () => 'root=%2Fws', envState: { gutterTarget: null },
  runConfigs: [{ id: 'old' }], detectedConfigs: [], selectedConfigId: null, projectEnv: null as unknown,
  envLoading: false, envError: null as string | null, toolchains: [{ ecosystem: 'go' }], toolchainsLoading: false, toolchainsError: null as string | null,
});

test('I4: a quiet read of the run configurations shows no loading state and keeps the list on failure', async () => {
  const read = deferred<unknown>();
  let next: () => Promise<unknown> = () => read.promise;
  const m = envController({ get: () => next() });
  const h = envHost();
  const done = m.fetchEnvironments(h, { mode: 'fast', quiet: true });
  assert.equal(h.envLoading, false);
  read.resolve({ env: { go_root: '/go' }, configs: [{ id: 'new', name: 'n', runner: 'go_run' }] });
  await done;
  assert.deepEqual(plain(h.runConfigs.map((c) => c.id)), ['new']);
  next = async () => { throw new Error('offline'); };
  await m.fetchEnvironments(h, { mode: 'fast', quiet: true });
  assert.equal(h.envError, null);
  assert.deepEqual(plain(h.runConfigs.map((c) => c.id)), ['new']);
});

test('I4: a fast read keeps what only the full read knows (effective variables, venvs, accelerators)', async () => {
  let resp: Record<string, unknown> = { env: {}, configs: [], effective_env: { PATH: '/bin' }, python_venvs: [{ path: '/ws/.venv' }], accelerators: [{ id: 'mps' }], dotenv_files: ['.env'] };
  const m = envController({ get: async () => resp });
  const h = envHost() as ReturnType<typeof envHost> & Record<string, unknown>;
  await m.fetchEnvironments(h);
  resp = { env: { go_root: '/go' }, configs: [], effective_env: {}, python_venvs: [], accelerators: [], dotenv_files: [] };
  await m.fetchEnvironments(h, { mode: 'fast', quiet: true });
  assert.deepEqual(plain(h.effectiveEnv), { PATH: '/bin' });
  assert.deepEqual(plain(h.pythonVenvs), [{ path: '/ws/.venv' }]);
  assert.deepEqual(plain(h.projectEnv), { go_root: '/go' });
  await m.fetchEnvironments(h, { quiet: true });
  assert.deepEqual(plain([h.effectiveEnv, h.pythonVenvs]), [{}, []], 'the full read is the truth');
});

test('I4: a folder attached or removed in another window follows; one only this window knows stays', async () => {
  let roots = ['/ws/a', '/ws/b'];
  const m = envController({ get: async () => ({ env: { additional_roots: roots }, configs: [] }) });
  const synced: unknown[] = [];
  const h = { ...envHost(), syncAdditionalRootsFromEnv: (now: string[], gone: string[]) => { synced.push([now, gone]); } };
  await m.fetchEnvironments(h, { mode: 'fast', quiet: true });
  roots = ['/ws/b', '/ws/c'];
  await m.fetchEnvironments(h, { mode: 'fast', quiet: true });
  roots = [];
  await m.fetchEnvironments(h, { mode: 'fast', quiet: true });
  await m.fetchEnvironments(h, { mode: 'fast', quiet: true });
  assert.deepEqual(plain(synced), [[['/ws/a', '/ws/b'], []], [['/ws/b', '/ws/c'], ['/ws/a']], [[], ['/ws/b', '/ws/c']]]);
});

test('I4: a slow read that began before a folder was attached here does not remove it', async () => {
  const read = deferred<unknown>();
  const m = envController({ get: () => read.promise });
  const synced: unknown[] = [];
  const h = { ...envHost(), projectEnv: { additional_roots: ['/ws/a', '/ws/b'] } as unknown, syncAdditionalRootsFromEnv: (now: string[], gone: string[]) => { synced.push([now, gone]); } };
  const done = m.fetchEnvironments(h, { quiet: true });
  h.projectEnv = { additional_roots: ['/ws/a', '/ws/b', '/ws/new'] };
  read.resolve({ env: { additional_roots: ['/ws/a'] }, configs: [] });
  await done;
  assert.deepEqual(plain(synced), [[['/ws/a'], ['/ws/b']]]);
});

test('I4: a change elsewhere re-reads as much as this window has loaded', () => {
  const reads: unknown[] = [], cues: { kinds: string[]; refetch: () => unknown }[] = [];
  const ide = { hasTarget: true, environmentsOpen: false, envState: { envFullLoaded: false }, toolchains: [], plugins: [], pluginCatalog: [], loadEnvironments: (o: unknown) => { reads.push(o); } };
  loadSource(ideUrl('store/ideLiveSync.svelte.ts'), {
    '../../../lib/pageActive.svelte': { usePageActive: () => () => true },
    '../../../lib/resourceSync.svelte': { useResourceSync: (o: (typeof cues)[number]) => cues.push(o) },
    '../ideStore.svelte': { ide },
  }).useIdeLive();
  const cue = cues.find((c) => c.kinds.includes('ide_run_config'))!;
  cue.refetch();
  ide.envState.envFullLoaded = true; cue.refetch();
  ide.envState.envFullLoaded = false; ide.environmentsOpen = true; cue.refetch();
  assert.deepEqual(plain(reads), [{ mode: 'fast', quiet: true }, { quiet: true }, { quiet: true }]);
});

test('I4: a quiet read of the SDKs does the same', async () => {
  const read = deferred<unknown>();
  let next: () => Promise<unknown> = () => read.promise;
  const m = envController({ long: { get: () => next() } });
  const h = envHost();
  const done = m.fetchToolchains(h, () => {}, { quiet: true });
  assert.equal(h.toolchainsLoading, false);
  read.resolve({ ecosystems: [{ ecosystem: 'rust', detected: [] }] });
  await done;
  assert.deepEqual(h.toolchains.map((t) => t.ecosystem), ['rust']);
  next = async () => { throw new Error('offline'); };
  await m.fetchToolchains(h, () => {}, { quiet: true });
  assert.equal(h.toolchainsError, null);
  assert.equal(h.toolchains.length, 1);
});

// -- I7: a simulator booted outside Otto -------------------------------------------
test('I7: a quiet device refresh shows no loading state, keeps the list on failure, and never forces a scan', async () => {
  const asked: unknown[] = [];
  let answer: () => Promise<unknown> = async () => ({ devices: [{ id: 'a', name: 'A', platform: 'ios', state: 'shutdown' }], status: null });
  const state = Object.assign((v: unknown) => v, { raw: (v: unknown) => v });
  const mod = loadSource(ideUrl('devices/ideDevicesState.svelte.ts'), {
    '../../../lib/intlCache.ts': { getCollator: () => new Intl.Collator() },
    '../../../lib/api/simulators': { simulatorsApi: { devices: (o: unknown) => { asked.push(o); return answer(); } } },
    '../../../lib/loadError': { loadErrorText: String },
    '../../../lib/toast.svelte': { toasts: {} }, '../../../lib/toastError': { toastError() {} },
    './ideDeviceRunTarget': { setIdeMobileRunTarget() {} }, './ideDevServerDetect': { nativeDeviceRunId: () => '' },
  }, { $state: state, $derived: Object.assign((v: unknown) => v, { by: () => null }), sessionStorage: { getItem: () => 'a', setItem() {}, removeItem() {} } });
  const s = mod.ideDevices;
  await s.refresh();
  const read = deferred<unknown>();
  answer = () => read.promise;
  const quiet = s.refreshQuietly();
  assert.equal(s.loading, false);
  read.resolve({ devices: [{ id: 'a', name: 'A', platform: 'ios', state: 'booted' }], status: null });
  await quiet;
  assert.equal(s.devices[0].state, 'booted');
  answer = async () => { throw new Error('simctl'); };
  assert.equal(await s.refreshQuietly(), false, 'false makes the poller back off');
  assert.equal(s.error, null);
  assert.equal(s.devices.length, 1);
  assert.deepEqual(plain(asked.slice(1)), [{ refresh: false }, { refresh: false }]);
});

// -- I6: saves made while Local History is open --------------------------------------
test('I6: new entries join the list; the selected one keeps its object and its place', () => {
  const { joinHistoryEntries } = loadSource(ideUrl('history/ideCompareLayout.ts'), {});
  const e = (id: string) => ({ id });
  const shown = [e('3'), e('2'), e('1')];
  assert.equal(joinHistoryEntries([e('3'), e('2'), e('1')], shown, '2'), null, 'nothing new: nothing is touched');
  const next = joinHistoryEntries([e('4'), e('3'), e('2'), e('1')], shown, '2');
  assert.deepEqual(plain(next.map((x: { id: string }) => x.id)), ['4', '3', '2', '1']);
  assert.equal(next[2], shown[1]);
  assert.deepEqual(plain(joinHistoryEntries([e('5'), e('4'), e('3')], shown, '1').map((x: { id: string }) => x.id)), ['5', '4', '3', '1'], 'pushed off the page, still selected');
});
