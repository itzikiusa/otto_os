// The IDE store's debug-session hub (IdeDebugHub) on fake transports: several
// sessions in one window — switching keeps each one's REPL, a stop routes to
// the view or to the switcher, one stream per live session, Stop / Restart /
// Close per session, and the shown session survives a reload.
import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { loadSource } from './sourceHarness.ts';

/** Values built inside the loaded module's realm compare by structure. */
const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v)) as T;

type Snap = { id: string; state: string; stop_seq?: number; title?: string; language?: string; config_id?: string | null; paused_file?: string; paused_line?: number; launch?: unknown; target_root?: string; breakpoints?: unknown[] };
const snap = (id: string, state: string, extra: Partial<Snap> = {}): Snap => ({
  id, state, title: `Debug ${id} (dlv)`, language: 'go', breakpoints: [],
  ...(state === 'paused' ? { stop_seq: 1, paused_file: `/ws/${id}/main.go`, paused_line: 7 } : {}), ...extra,
});

function setup(storage = new Map<string, string>()) {
  const calls = { put: [] as string[], sent: [] as unknown[][], online: false, saved: 0, actions: [] as string[], streams: [] as string[], aborted: [] as string[], hold: null as Promise<void> | null, daemon: [] as Snap[] };
  const m = {
    normalizeIncomingDebugSnapshot: (_h: unknown, raw: Snap) => ({ snap: raw }),
    syncSnapshotBreakpointsToStore: () => {},
    resetForNewDebugSession: (h: { replEntries: unknown[] }, prev: Snap | null, next: Snap) => { if (prev && prev.id !== next.id) h.replEntries = []; },
    debugRevealTarget: (s: Snap | null) => (s?.state === 'paused' && s.paused_file ? { path: s.paused_file, line: s.paused_line, key: `${s.paused_file}:${s.paused_line}` } : null),
    syncStopVariables: () => {},
    attachDebugSessionStream: (_h: unknown, id: string) => {
      calls.streams.push(id);
      const c = new AbortController();
      c.signal.addEventListener('abort', () => calls.aborted.push(id));
      return c;
    },
    sendDebugAction: async (_h: unknown, action: string, _x: unknown, onSnap: (s: Snap) => void, s: Snap) => {
      calls.actions.push(`${action}:${s.id}`);
      if (action === 'stop' && calls.hold) await calls.hold;
      if (action === 'stop' || action === 'kill') onSnap({ ...s, state: 'terminated' });
    },
  };
  const { IdeDebugHub } = loadSource(new URL('../src/modules/ide/store/ideDebugHub.ts', import.meta.url), {
    '../../../lib/api/client': { api: {
      put: async (url: string, body: { breakpoints: unknown[] }) => {
        calls.put.push(url); calls.sent.push(plain(body.breakpoints).map((b) => `${(b as { path: string }).path}:${(b as { line: number }).line}`));
        if (!calls.online) throw new Error('offline');
        const id = url.split('/')[4];
        return { session: { ...host.debugSessions.find((s) => s.id === id)!, breakpoints: body.breakpoints } };
      },
      bg: { get: async () => ({ sessions: calls.daemon }) },
    } },
    '../../../lib/idePreferences.svelte': { idePreferences: { current: { autoSave: false } } },
    '../../../lib/storage': { lsGet: (k: string) => storage.get(k) ?? null, lsSet: (k: string, v: string) => storage.set(k, v) },
    './ideLazyModules': { debugEnvLoaded: () => m, loadDebugEnvMod: async () => m },
    '../shell/ideProjectHelpers': { saveBreakpointsLocal: () => { calls.saved++; } },
    './ideTypes': { ideTargetKey: (t: { kind: string; root: string }) => `${t.kind}:${t.root}` },
  }, {}, { relative: true });
  const host = {
    target: { kind: 'local', root: '/ws' },
    debugState: { sessions: [] as Snap[], attention: [] as string[], stopping: [] as string[] },
    get debugSessions() { return this.debugState.sessions; },
    activeDebug: null as Snap | null,
    replEntries: [] as Array<{ id: string }>,
    expandedVariables: {},
    debugStreamActive: false,
    lastDebugLaunch: null as unknown,
    collabIsGuest: false,
    runConfigs: [{ id: 'cfg_gw', name: 'svc-gateway' }],
    breakpointsByPath: {} as Record<string, { path: string; line: number }[]>,
    get effectiveBreakpoints() { return Object.values(this.breakpointsByPath).flat(); },
    resolvePath: (p: string) => p,
    breakOnExceptions: false,
    opened: [] as string[],
    started: [] as unknown[],
    async openFile(p: string, o: { line: number }) { host.opened.push(`${p}:${o.line}`); },
    async refreshWatches() {},
    async flushAutoSave() {},
    async startDebug(o: unknown) { host.started.push(o); },
  };
  return { hub: new IdeDebugHub(host), host, calls, storage };
}

describe('IdeDebugHub: several sessions in one window', () => {
  it('a launch is shown, the other keeps running; switching keeps each session\'s REPL', () => {
    const { hub, host, calls, storage } = setup();
    hub.apply(snap('gw', 'running', { config_id: 'cfg_gw' }), { launched: true });
    hub.apply(snap('orders', 'running'), { launched: true });
    assert.equal(host.activeDebug?.id, 'orders');
    assert.deepEqual(plain(calls.streams), ['gw', 'orders'], 'one event stream per live session');
    assert.deepEqual(plain(hub.items.map((i: { name: string; state: string; selected: boolean }) => [i.name, i.state, i.selected])), [
      ['svc-gateway', 'running', false], ['orders', 'running', true],
    ]);
    host.replEntries = [{ id: 'orders-eval' }];
    hub.select('gw');
    assert.equal(host.activeDebug?.id, 'gw');
    assert.deepEqual(plain(host.replEntries), [], 'the gateway has no REPL lines of its own');
    assert.equal(storage.get('otto.ide.debugSelected:local:/ws'), 'gw', 'the shown session is remembered per project');
    hub.select('orders');
    assert.deepEqual(plain(host.replEntries), [{ id: 'orders-eval' }], 'switching back brings its REPL back');
  });

  it('a stop takes the view only when nothing else is paused; otherwise it is marked', () => {
    const { hub, host } = setup();
    hub.apply(snap('gw', 'running'), { launched: true });
    hub.apply(snap('orders', 'running'), { launched: true });
    hub.apply(snap('web', 'running', { language: 'typescript' }), { launched: true });
    hub.apply(snap('gw', 'paused'));
    assert.equal(host.activeDebug?.id, 'gw');
    assert.deepEqual(plain(host.opened), ['/ws/gw/main.go:7'], 'the editor shows the paused line of the shown session');
    hub.apply(snap('orders', 'paused'));
    assert.equal(host.activeDebug?.id, 'gw', 'the view is not stolen');
    assert.deepEqual(plain(host.debugState.attention), ['orders']);
    assert.deepEqual(plain(host.opened), ['/ws/gw/main.go:7']);
    hub.select('orders');
    assert.deepEqual(plain(host.debugState.attention), []);
    assert.deepEqual(plain(host.opened), ['/ws/gw/main.go:7', '/ws/orders/main.go:7']);
  });

  it('Stop acts on one session; Stop all on the live ones; a closed ended session hands the view on', async () => {
    const { hub, host, calls } = setup();
    hub.apply(snap('gw', 'running'), { launched: true });
    hub.apply(snap('orders', 'paused'), { launched: true });
    hub.apply(snap('web', 'running'), { launched: true });
    await hub.stop('orders');
    assert.deepEqual(plain(calls.actions), ['stop:orders']);
    assert.deepEqual(plain(calls.aborted), ['orders'], 'only the stopped session\'s stream ends');
    assert.deepEqual(plain(host.debugSessions.map((s) => s.state)), ['running', 'terminated', 'running']);
    await hub.stopAll();
    assert.deepEqual(plain(calls.actions), ['stop:orders', 'stop:gw', 'stop:web'], 'an ended session is not stopped again');
    hub.select('orders');
    hub.close('orders');
    assert.deepEqual(plain(host.debugSessions.map((s) => s.id)), ['gw', 'web']);
    assert.equal(host.activeDebug?.id, 'web');
  });

  it('Stop pressed again while its Stop is in flight kills; Restart while stopping kills and launches again', async () => {
    const { hub, host, calls } = setup();
    hub.apply(snap('gw', 'running', { config_id: 'cfg_gw' }), { launched: true });
    hub.apply(snap('orders', 'running'), { launched: true });
    let release = (): void => {};
    calls.hold = new Promise<void>((r) => (release = r));
    const first = hub.stop('gw');
    assert.deepEqual(plain(host.debugState.stopping), ['gw'], 'only the pressed session is stopping');
    await hub.stop('gw');
    assert.deepEqual(plain(calls.actions).sort(), ['kill:gw', 'stop:gw']);
    const second = hub.stop('orders');
    await hub.restart('orders');
    assert.deepEqual(plain(calls.actions).sort(), ['kill:gw', 'kill:orders', 'stop:gw', 'stop:orders']);
    assert.equal(host.started.length, 1, 'Restart while stopping launches once, after the kill');
    release();
    await Promise.all([first, second]);
    assert.deepEqual(plain(host.debugState.stopping), []);
  });

  it('Restart: a live session restarts on the daemon, an ended one launches again what it ran', async () => {
    const { hub, host, calls } = setup();
    host.lastDebugLaunch = { language: 'go', launch: { program: '/ws/gw/cmd' } };
    hub.apply(snap('gw', 'running'), { launched: true });
    host.lastDebugLaunch = { configId: 'cfg_orders' };
    hub.apply(snap('orders', 'running'), { launched: true });
    await hub.restart('orders');
    assert.deepEqual(plain(calls.actions), ['restart:orders']);
    hub.apply(snap('gw', 'terminated'));
    await hub.restart('gw');
    assert.deepEqual(plain(host.started), [{ language: 'go', launch: { program: '/ws/gw/cmd' } }]);
  });

  it('shared breakpoints go to every live session', async () => {
    const { hub, calls } = setup();
    hub.apply(snap('gw', 'running'), { launched: true });
    hub.apply(snap('orders', 'terminated'));
    hub.apply(snap('web', 'paused'));
    await hub.syncBreakpoints();
    assert.deepEqual(plain(calls.put.sort()), ['/ide/debug/sessions/gw/breakpoints', '/ide/debug/sessions/web/breakpoints']);
  });

  it('an agent\'s evaluation in a session not shown stays with that session', () => {
    const { hub, host } = setup();
    hub.apply(snap('agent', 'paused'), { launched: true });
    hub.apply(snap('mine', 'running'), { launched: true });
    hub.addRepl('agent', { id: 'a1' });
    assert.deepEqual(plain(host.replEntries), []);
    hub.select('agent');
    assert.deepEqual(plain(host.replEntries), [{ id: 'a1' }]);
  });

  it('after a reload: re-attaches this project\'s live sessions and shows the one shown last', async () => {
    const storage = new Map([['otto.ide.debugSelected:local:/ws', 'gw']]);
    const { hub, host, calls } = setup(storage);
    const daemon = [
      snap('web', 'paused', { target_root: '/ws' }),
      snap('other', 'paused', { target_root: '/elsewhere' }),
      snap('gw', 'running', { target_root: '/ws' }),
      snap('old', 'terminated', { target_root: '/ws' }),
    ];
    await hub.reattach(daemon);
    assert.equal(host.activeDebug?.id, 'gw', 'the remembered session, though another one is paused');
    assert.deepEqual(plain(host.debugSessions.map((s) => s.id)), ['gw', 'web']);
    assert.deepEqual(plain(host.debugState.attention), ['web'], 'a paused session not shown is marked');
    assert.deepEqual(plain(calls.streams.sort()), ['gw', 'web']);
    hub.dropAll();
    assert.deepEqual(plain(calls.aborted.sort()), ['gw', 'web'], 'leaving the project ends every stream');
  });

  it('after a reload any panel that shows sessions (Services too) re-attaches the live ones', async () => {
    const { hub, calls } = setup(new Map());
    calls.daemon = [snap('web', 'running', { target_root: '/ws' }), snap('gw', 'running', { target_root: '/ws' })];
    await hub.followLive(new AbortController().signal);
    assert.deepEqual(plain(hub.items.map((i: { id: string }) => i.id)), ['gw', 'web']);
  });

  it('a session started in another window appears; it never takes the view or the editor from this one', async () => {
    const { hub, host, calls } = setup();
    hub.apply(snap('mine', 'running'), { launched: true });
    calls.daemon = [snap('theirs', 'running', { target_root: '/ws' }), snap('other', 'running', { target_root: '/elsewhere' }), snap('mine', 'running', { target_root: '/ws' })];
    await hub.followLive(new AbortController().signal);
    assert.deepEqual(plain(host.debugSessions.map((s) => s.id)), ['mine', 'theirs']);
    hub.apply(snap('theirs', 'paused'));
    assert.equal(host.activeDebug?.id, 'mine');
    assert.deepEqual(plain(host.debugState.attention), ['theirs']);
    assert.deepEqual(plain(host.opened), []);
    hub.select('theirs');
    assert.deepEqual(plain(host.opened), ['/ws/theirs/main.go:7'], 'choosing it opens its line');
  });

  it('an empty Debugger shows a session started in another window without opening its file', async () => {
    const { hub, host, calls } = setup();
    calls.daemon = [snap('theirs', 'running', { target_root: '/ws' })];
    await hub.followOthers(new AbortController().signal);
    assert.equal(host.activeDebug?.id, 'theirs');
    hub.apply(snap('theirs', 'paused'));
    assert.equal(host.activeDebug?.state, 'paused');
    assert.deepEqual(plain(host.opened), [], 'this window is reading something else');
    hub.apply(snap('theirs', 'running'));
    hub.adopt('theirs');
    hub.apply(snap('theirs', 'paused', { stop_seq: 2 }));
    assert.deepEqual(plain(host.opened), ['/ws/theirs/main.go:7'], 'once it is driven from here the editor follows');
  });

  const bp = (line: number, path = '/ws/main.go') => ({ path, line, enabled: true });
  /** A window with an empty Debugger that follows a session started elsewhere. */
  async function following(own: ReturnType<typeof bp>[], theirs: ReturnType<typeof bp>[]) {
    const w = setup();
    w.calls.online = true;
    if (own.length) w.host.breakpointsByPath = { '/ws/main.go': own };
    w.calls.daemon = [snap('theirs', 'paused', { target_root: '/ws', breakpoints: theirs })];
    await w.hub.followOthers(new AbortController().signal);
    assert.equal(w.host.activeDebug?.id, 'theirs');
    assert.deepEqual(plain(w.calls.put), [], 'following alone sends nothing');
    return w;
  }

  it('driving a followed session gives it this window\'s breakpoints first, and keeps the ones it had', async () => {
    const { hub, host, calls } = await following([bp(3)], [bp(9)]);
    await hub.adopt('theirs');
    assert.deepEqual(plain(calls.sent), [['/ws/main.go:3', '/ws/main.go:9']], 'sent before the command goes out');
    assert.deepEqual(plain(host.breakpointsByPath['/ws/main.go'].map((b) => b.line)), [3, 9], 'the ones it stops at are shown here too');
    assert.equal(calls.saved, 1);
    await hub.adopt('theirs');
    assert.equal(calls.put.length, 1, 'once');
  });

  it('a command right after choosing the session waits for its breakpoints', async () => {
    const { hub, calls } = await following([bp(3)], []);
    hub.select('theirs');
    let ready = false;
    const command = hub.adopt('theirs').then(() => { ready = true; });
    assert.equal(ready, false);
    await command;
    assert.equal(calls.put.length, 1);
  });

  it('a breakpoint set or removed while a followed session is shown reaches it', async () => {
    const a = await following([], [bp(9)]);
    a.host.breakpointsByPath = { '/ws/main.go': [bp(5)] };
    await a.hub.syncBreakpoints();
    assert.deepEqual(plain(a.calls.sent), [['/ws/main.go:5', '/ws/main.go:9']]);
    const b = await following([bp(5), bp(9)], [bp(5), bp(9)]);
    b.host.breakpointsByPath = { '/ws/main.go': [bp(9)] };
    await b.hub.syncBreakpoints();
    assert.deepEqual(plain(b.calls.sent), [['/ws/main.go:9']], 'the one just removed does not come back');
  });

  it('a breakpoint edit leaves a followed session that is not shown alone', async () => {
    const { hub, host, calls } = setup();
    hub.apply(snap('mine', 'running'), { launched: true });
    calls.daemon = [snap('theirs', 'running', { target_root: '/ws' })];
    await hub.followOthers(new AbortController().signal);
    host.breakpointsByPath = { '/ws/main.go': [bp(5)] };
    await hub.syncBreakpoints();
    assert.deepEqual(plain(calls.put), ['/ide/debug/sessions/mine/breakpoints']);
  });

  it('after a reload the chips keep start order when the newer session is the one shown', async () => {
    const { hub, host } = setup(new Map([['otto.ide.debugSelected:local:/ws', 'web']]));
    // Newest first, as the daemon lists them: gw started first.
    await hub.reattach([snap('web', 'running', { target_root: '/ws' }), snap('gw', 'running', { target_root: '/ws' })]);
    assert.equal(host.activeDebug?.id, 'web');
    assert.deepEqual(plain(hub.items.map((i: { id: string }) => i.id)), ['gw', 'web']);
  });
});
