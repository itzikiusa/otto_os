// Several debug sessions in one IDE window: which snapshot takes the view, what
// the switcher lists, which launch asks before running twice, one breakpoint
// verification for all sessions, and the session shown again after a reload.
import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  debugSelectionKey, debugSessionItems, debugSessionLabel, isEndedDebug, liveDebugTwin, mergedBreakpoints, pickShownSession,
  reattachableSessions, routeDebugSnapshot, upsertDebugSession, withoutEndedTwins,
} from '../src/modules/ide/debug/ideDebugSessions.ts';
import type { IdeDebugSessionSnapshot } from '../src/modules/ide/store/ideTypes.ts';

type S = IdeDebugSessionSnapshot;
const snap = (id: string, state: string, extra: Partial<S> = {}): S =>
  ({ id, title: `Debug ${id} (dlv)`, language: 'go', state, stop_seq: state === 'paused' ? 1 : 0, breakpoints: [], output: [], ...extra }) as unknown as S;

/** The store's routing, as `IdeStore.applyDebugSnapshot` / `selectDebugSession` do it. */
class Window {
  sessions: S[] = [];
  selected: string | null = null;
  attention: string[] = [];
  apply(next: S, launched = false): 'show' | 'mark' | 'keep' {
    const prev = this.sessions.find((s) => s.id === next.id) ?? null;
    const route = routeDebugSnapshot(this.sessions, this.selected, prev, next, launched);
    this.sessions = upsertDebugSession(this.sessions, next);
    if (launched) this.sessions = withoutEndedTwins(this.sessions, next);
    if (route === 'show') this.select(next.id);
    else if (route === 'mark' && !this.attention.includes(next.id)) this.attention = [...this.attention, next.id];
    return route;
  }
  select(id: string): void {
    this.selected = id;
    this.attention = this.attention.filter((x) => x !== id);
  }
}

describe('pause routing between sessions', () => {
  it('a launch is shown; the other session keeps running in the switcher', () => {
    const w = new Window();
    assert.equal(w.apply(snap('gateway', 'starting'), true), 'show');
    assert.equal(w.apply(snap('orders', 'starting'), true), 'show');
    assert.equal(w.selected, 'orders');
    assert.equal(w.apply(snap('gateway', 'running')), 'keep', 'a running update never takes the view');
    assert.deepEqual(w.sessions.map((s) => s.id), ['gateway', 'orders']);
  });

  it('a stop takes the view when nothing else is paused', () => {
    const w = new Window();
    w.apply(snap('gateway', 'running'), true);
    w.apply(snap('orders', 'running'), true);
    assert.equal(w.apply(snap('gateway', 'paused')), 'show');
    assert.equal(w.selected, 'gateway');
  });

  it('a stop while another session is paused is marked, not shown', () => {
    const w = new Window();
    w.apply(snap('gateway', 'running'), true);
    w.apply(snap('orders', 'running'), true);
    w.apply(snap('web', 'running'), true);
    w.apply(snap('gateway', 'paused'));
    assert.equal(w.apply(snap('orders', 'paused')), 'mark');
    assert.equal(w.selected, 'gateway', 'the paused session in view stays');
    assert.deepEqual(w.attention, ['orders']);
    // A paused session that is not in view also counts as "something paused".
    w.select('web');
    assert.equal(w.apply(snap('gateway', 'paused', { stop_seq: 2 })), 'mark');
    assert.deepEqual(w.attention, ['orders', 'gateway']);
    w.select('orders');
    assert.deepEqual(w.attention, ['gateway'], 'showing a marked session clears its mark');
  });

  it('only a NEW stop of a session not in view routes; the same stop again does not', () => {
    const w = new Window();
    w.apply(snap('orders', 'running'), true);
    w.apply(snap('gateway', 'paused'), true);
    assert.equal(w.apply(snap('orders', 'paused', { stop_seq: 1 })), 'mark');
    assert.equal(w.apply(snap('orders', 'paused', { stop_seq: 1, revision: 9 } as Partial<S>)), 'keep', 'same stop_seq');
    assert.equal(w.apply(snap('orders', 'running')), 'keep');
    assert.equal(w.apply(snap('orders', 'paused', { stop_seq: 2 })), 'mark', 'the next stop after a step');
    assert.equal(w.apply(snap('gateway', 'running')), 'show', 'the session in view always updates the view');
  });

  it('keeps its invariants over random event sequences', () => {
    let seed = 7;
    const rnd = (n: number): number => { seed = (seed * 1103515245 + 12345) % 2147483648; return seed % n; };
    const states = ['starting', 'running', 'paused', 'terminated'];
    for (let run = 0; run < 200; run++) {
      const w = new Window();
      const stops: Record<string, number> = {};
      for (let step = 0; step < 30; step++) {
        const id = `s${rnd(4)}`;
        const state = states[rnd(states.length)];
        if (state === 'paused') stops[id] = (stops[id] ?? 0) + rnd(2);
        const otherPaused = w.sessions.some((s) => s.id !== id && s.state === 'paused');
        const route = w.apply(snap(id, state, { stop_seq: stops[id] ?? 0 }), rnd(5) === 0);
        assert.ok(w.selected && w.sessions.some((s) => s.id === w.selected), 'a shown session always exists');
        if (route === 'mark') assert.ok(otherPaused, 'marked only while another session is paused');
        assert.ok(!w.attention.includes(w.selected!), 'the shown session is never marked');
      }
    }
  });
});

describe('the switcher and the Services list', () => {
  it('lists name, run configuration, language and state in start order', () => {
    const list = [
      snap('a', 'paused', { config_id: 'cfg_gw' }),
      snap('b', 'running', { title: 'Debug app.component.ts (js-debug)', language: 'typescript' }),
      snap('c', 'terminated'),
      snap('d', 'starting'),
    ];
    const items = debugSessionItems(list, 'b', ['a'], (id) => (id === 'cfg_gw' ? 'svc-gateway' : undefined));
    assert.deepEqual(items.map((i) => [i.name, i.config_id, i.language, i.state, i.selected, i.attention]), [
      ['svc-gateway', 'cfg_gw', 'go', 'paused', false, true],
      ['app.component.ts', null, 'typescript', 'running', true, false],
      ['c', null, 'go', 'exited', false, false],
      ['d', null, 'go', 'starting', false, false],
    ]);
    assert.equal(debugSessionLabel({ title: '' }), 'The current debug session');
    assert.equal(isEndedDebug({ state: 'error' }), true);
  });

  it('a relaunch replaces the ended session of the same launch, never a live one or another launch', () => {
    const gw = { program: '/ws/gw/cmd/gw', test_name: null } as S['launch'];
    const list = [
      snap('old', 'terminated', { launch: gw }),
      snap('other', 'terminated', { launch: { program: '/ws/orders' } as S['launch'] }),
      snap('live', 'running', { launch: gw }),
    ];
    const next = snap('new', 'starting', { launch: gw });
    assert.deepEqual(withoutEndedTwins([...list, next], next).map((s) => s.id), ['other', 'live', 'new']);
  });
});

describe('a second run of the same launch', () => {
  const list = [
    snap('cfg', 'running', { config_id: 'cfg_gw', launch: { program: '/ws/gw' } as S['launch'] }),
    snap('test', 'paused', { launch: { program: '/ws/orders/pkg', test_name: '^TestX$' } as S['launch'] }),
    snap('ended', 'terminated', { launch: { program: '/ws/web' } as S['launch'] }),
  ];
  it('finds the live session of the same configuration or program and test', () => {
    assert.equal(liveDebugTwin(list, 'cfg_gw', { program: '/ws/other' })?.id, 'cfg');
    assert.equal(liveDebugTwin(list, undefined, { program: '/ws/orders/pkg', test_name: '^TestX$' })?.id, 'test');
  });
  it('another configuration, test or program starts beside it without asking', () => {
    assert.equal(liveDebugTwin(list, 'cfg_orders', { program: '/ws/gw' }), null);
    assert.equal(liveDebugTwin(list, undefined, { program: '/ws/gw' }), null, 'a config session is not an ad-hoc launch');
    assert.equal(liveDebugTwin(list, undefined, { program: '/ws/orders/pkg', test_name: '^TestY$' }), null);
    assert.equal(liveDebugTwin(list, undefined, { program: '/ws/web' }), null, 'an ended session never asks');
    assert.equal(liveDebugTwin(list, undefined, { program: '/ws/orders/pkg', test_name: '^TestX$', attach_port: 2345 }), null);
  });
});

describe('shared breakpoints across sessions', () => {
  const bp = (path: string, line: number, verified?: boolean) => ({ path, line, enabled: true, ...(verified === undefined ? {} : { verified }) });
  it('verified when any live session bound it; a session that never got it says nothing', () => {
    const list = [
      snap('go1', 'paused', { breakpoints: [bp('/a.go', 3, true), bp('/b.go', 4, false), bp('/c.ts', 1)] }),
      snap('go2', 'running', { breakpoints: [bp('/a.go', 3, false), bp('/b.go', 4, true), bp('/c.ts', 1)] }),
      snap('web', 'running', { breakpoints: [bp('/a.go', 3), bp('/b.go', 4), bp('/c.ts', 1, true)] }),
      snap('gone', 'terminated', { breakpoints: [bp('/d.go', 9, true)] }),
    ];
    const merged = mergedBreakpoints(list)!;
    assert.deepEqual(merged.map((b) => [b.path, b.line, b.verified]), [['/a.go', 3, true], ['/b.go', 4, true], ['/c.ts', 1, true]]);
    assert.equal(mergedBreakpoints([list[3]]), null, 'no live session: the store clears verification');
  });
});

describe('kept state: the shown session after a reload', () => {
  it('re-attaches to this project\'s live sessions and shows the one shown last, else the newest', () => {
    const daemon = [
      { id: 'c', state: 'running', target_root: '/ws/app' },
      { id: 'b', state: 'paused', target_root: '/ws/app' },
      { id: 'x', state: 'paused', target_root: '/ws/other' },
      { id: 'a', state: 'terminated', target_root: '/ws/app' },
    ];
    const live = reattachableSessions(daemon, '/ws/app');
    assert.deepEqual(live.map((s) => s.id), ['b', 'c']);
    assert.equal(pickShownSession(live, 'b')?.id, 'b');
    assert.equal(pickShownSession(live, 'gone')?.id, 'c');
    assert.equal(pickShownSession(live, null)?.id, 'c');
    assert.equal(pickShownSession([], 'b'), null);
    assert.notEqual(debugSelectionKey('local::/ws/app'), debugSelectionKey('local::/ws/other'));
  });
});
