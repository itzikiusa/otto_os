import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { CompactQueue } from '../src/lib/components/termCompactQueue.ts';
import { resizeDecision } from '../src/lib/components/termFlow.ts';
import * as memo from '../src/lib/components/termFindMemo.ts';
import {
  PARK_SCROLLBACK,
  captureOrPreserveParkAnchor,
  parkScrollbackTarget,
  resolveParkAnchorRestore,
} from '../src/lib/components/termPark.ts';

const src = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
const grid = loadSource(new URL('termGridSync.ts', src), {}, {}, { relative: true });

function pane() {
  const sent: number[] = [], reflows: number[] = [];
  const timers = new Map<() => void, number>();
  let now = 0;
  const term = { cols: 80, rows: 36, options: {fontSize: 13} };
  const container = {clientWidth: 650, clientHeight: 600, setAttribute() {}};
  const p = componentFunctions(src, ['deferLocalResize', 'safeFit', 'sendResize', 'cancelResizeTimer', 'confirmResizeStep',
    'scheduleResizeCompact', 'runResizeCompact', 'cancelResizeCompact', 'rebuildFromServer'], {
    ...grid, resizeDecision, term, container, ui: {termFontSize: 13}, viewport: {navDrawer: false},
    lastRows: 36, lastCols: 80, lastFitBoxW: 650, lastFitBoxH: 600, lastFitFont: 13, lastFitZoom: 13,
    lastFitPhone: false, localReflowed: false, preferDom: true, connected: true, wheelCtl: null,
    measuredGrid: {...term}, preferredGrid: {...term}, resizeSendTimer: null, resizeForcePending: false, confirmGrid: null,
    gridSync: {settle() {}}, mirroring: () => false, MIN_FIT_COLS: 80, effFontSize: 13,
    fit: {proposeDimensions: () => ({cols: 80, rows: Math.floor(container.clientHeight / 16.5)})},
    stabilizeAutoFontSize: () => 13, fittedFontSize: 13, onfontfit: null,
    measureTerminalGrid: (_t: unknown, _c: unknown, dims: unknown) => dims,
    applyGrid(g: typeof term) {
      if (term.rows !== g.rows) { reflows.push(g.rows); p.localReflowed = true; }
      term.rows = g.rows;
      p.preferredGrid = g;
    },
    resizeCompactTimer: null, compactPending: false, snapshotEpoch: 1, compactDeferred: false,
    RESIZE_COMPACT_MS: 300, compactEligible: () => true, compactQueue: new CompactQueue(),
    compactClient: {lastFocus: () => 0, eligible: () => true, run: () => { throw Error('unexpected compact'); }},
    scrollback: 4000, horizontalOverflow: false, invalidateFitCache: () => { p.lastFitBoxW = p.lastFitBoxH = 0; },
    sendJson: ({rows}: {rows: number}) => sent.push(rows),
    setTimeout(fn: () => void, ms: number) { timers.set(fn, now + ms); return fn; },
    clearTimeout(fn: () => void) { timers.delete(fn); },
  });
  function height(px: number, force = false) {
    container.clientHeight = px;
    assert.ok(p.safeFit());
    p.sendResize(force);
  }
  function advance(ms: number) {
    const end = now + ms;
    while (timers.size) {
      const [fn, due] = [...timers].sort((a, b) => a[1] - b[1])[0];
      if (due > end) break;
      now = due; timers.delete(fn); fn();
    }
    now = end;
  }
  return {height, advance, sent, reflows, p};
}

for (const force of [false, true]) test('passing TUI collapse preserves xterm and PTY on ' + (force ? 'adoption' : 'resize'), () => {
  const t = pane();
  t.height(120, force); t.advance(160);
  assert.deepEqual(t.reflows, []);
  assert.deepEqual(t.sent, []);
  t.height(600); t.advance(500);
  assert.deepEqual(t.reflows, []);
  assert.ok(t.sent.every(rows => rows === 36));
});

test('normal drag stays immediate, a sustained TUI collapse eventually reaches the PTY once', () => {
  const t = pane();
  t.height(480);
  assert.deepEqual(t.reflows, [29]);
  t.advance(60);
  assert.deepEqual(t.sent, [29]);
  t.height(120); t.advance(500);
  assert.deepEqual(t.sent, [29, 7]);
  assert.deepEqual(t.reflows, [29, 7]);
});

test('a superseded socket cannot disconnect its replacement or deliver a stale exit', () => {
  const old: Record<string, any> = {readyState: 1};
  const frames: unknown[] = [];
  const p = componentFunctions(src, ['wireSocket'], {
    sock: old, WebSocket: { OPEN: 1 }, connected: true, closedByUs: false, exitCode: null,
    compactQueue: {cancel() {}}, compactClient: {}, disconnected: false,
    decodeTermFrame: (ev: any) => ev.data, onTermFrame: (f: any) => frames.push(f), scheduleReconnect() {},
  });
  p.wireSocket(old);
  const current: Record<string, any> = {readyState: 1};
  p.sock = current; p.wireSocket(current);
  old.onmessage({data: {type: 'exit'}});
  old.onclose();
  assert.equal(p.connected, true);
  assert.deepEqual(frames, []);
  current.onclose();
  assert.equal(p.disconnected, true);
});

function findBar() {
  const calls: any[] = [];
  const pending = new Set<() => void>();
  const p = componentFunctions(src, ['resetFind', 'clearLocalHighlights', 'clearFindQuery', 'scheduleServerSearch', 'sendServerSearch',
    'onTermFrame', 'onFindKey', 'afterAdopt', 'cancelLocalFind'], {
    ...memo, findOpen: true, findQuery: 'Error', findCaseSensitive: true, findRegex: true, keyContext: {}, openFind() {},
    findInput: null, search: null, term: null, serverSearchTimer: null, serverSearchQueue: [], localFindTimer: null,
    localCount: 0, localIdx: -1, localMiss: false, serverMatches: [], serverMatchIdx: -1, serverSearchPending: false,
    connectedSid: 'A', claimOnAttach: false, scheduleLocalFind() {}, requestAnimationFrame() {}, onsearchresult: null,
    sendJson(frame: any) { calls.push(frame); },
    clearTimeout(fn: () => void) { pending.delete(fn); },
    setTimeout(fn: () => void) { pending.add(fn); return fn; },
  });
  return { p, calls, flush() { for (const fn of pending) { pending.delete(fn); fn(); } } };
}

test('a parked find restores its own case and regex modes after another session changes them', () => {
  const {p, calls, flush} = findBar();
  p.resetFind('A');
  p.findCaseSensitive = p.findRegex = false;
  p.afterAdopt(); flush();
  assert.equal(calls[0].case_sensitive, true);
  assert.equal(calls[0].regex, true);
});

test('editing a search retires old scrollback hits before the local pass can jump to them', () => {
  const {p} = findBar();
  p.serverMatches = [{line: 1, text: 'old'}];
  p.serverMatchIdx = 0;
  p.scheduleServerSearch('new');
  assert.equal(p.serverMatches.length, 0);
  assert.equal(p.serverSearchPending, true);
});

test('clear cancels a debounced scrollback query', () => {
  const {p, calls, flush} = findBar();
  p.scheduleServerSearch('Error');
  p.clearFindQuery(); flush();
  assert.equal(calls.length, 0);
  assert.equal(p.serverSearchPending, false);
});

test('a mode toggle cannot strand a search when the daemon cancels superseded requests', () => {
  const {p, calls} = findBar();
  p.sendServerSearch('Error');
  p.findCaseSensitive = false;
  p.sendServerSearch('Error');
  // Only the last query on this socket replies. Process a follow-up if needed.
  for (let i = 0; i < 2; i++) {
    const latest = calls.at(-1);
    const matches = latest.case_sensitive ? [] : [{line: 5, text: 'error'}];
    p.onTermFrame({type: 'search_result', query: latest.query, matches});
    if (calls.at(-1) === latest) break;
  }
  assert.equal(p.serverSearchPending, false);
  assert.equal(p.serverMatches.length, 1);
});

test('IME candidate confirmation does not step the terminal search', () => {
  const {p} = findBar();
  let steps = 0;
  p.findNext = () => steps++;
  for (const flag of [{isComposing: true}, {keyCode: 229}]) p.onFindKey({key: 'Enter', ...flag, preventDefault() {}});
  assert.equal(steps, 0);
  p.onFindKey({key: 'Enter', preventDefault() {}});
  assert.equal(steps, 1);
});

test('parking a mirror keeps parsing at the other device’s PTY grid', () => {
  const sizes: number[] = [];
  const p = componentFunctions(src, ['parkEngine', 'mirroring'], {
    term: {cols: 90, rows: 42, options: {}, resize(cols: number) { sizes.push(cols); }, clearSelection() {}},
    lastCols: 80, lastRows: 17, gridSync: {owner: 'other', owed: true, pty: {cols: 90, rows: 42}},
    localReflowed: false, compactDeferred: false, connectedSid: 'a', compactPending: false,
    connected: true, snapshotEpoch: 1, resyncPending: false, gpuClient: {lastFocus: 0}, autoFocus: false,
    flow: {hold() {}}, writes: {}, fit: {}, search: {}, sock: {}, exitCode: null, preferDom: true,
    dropWebgl() {}, captureOrPreserveParkAnchor, parkScrollbackTarget, pendingParkAnchor: null, parkGap: null, onTermBlur() {}, onselection: null,
    compactQueue: {cancel() {}}, compactClient: {}, wireParked() {}, termPark: {put() {}},
    TermFlow: class {}, flowSink() {}, WriteQueue: class {}, writeSink() {}, canSendNow() {}, invalidateFitCache() {},
  });
  p.parkEngine();
  assert.deepEqual(sizes, []);
});

test('an adoption frame queued before switching sessions cannot resize the replacement', () => {
  let next: (() => void) | undefined, fits = 0;
  const p = componentFunctions(src, ['afterAdopt'], {
    ...memo, connectedSid: 'old', claimOnAttach: false, term: {}, connected: true,
    requestAnimationFrame(fn: () => void) { next = fn; }, webglAddon: {}, deferLocalResize: () => false, safeFit() { fits++; },
    measuredGrid: null, sendResize() {}, verifyFitSoon() {}, forceViewportRefresh() {}, syncViewportScroll() {},
    gridSync: {settle() {}}, wheelCtl: null,
  });
  p.afterAdopt();
  p.connectedSid = 'new'; p.term = {};
  next!();
  assert.equal(fits, 0);
});

test('opening Find again restores highlights and scrollback results for the retained query', () => {
  let searches = 0;
  const p = componentFunctions(src, ['openFind', 'refreshFind'], {
    findOpen: false, findQuery: 'Error', queueMicrotask() {},
    scheduleLocalFind() { searches++; }, scheduleServerSearch() { searches++; },
  });
  p.openFind(); p.openFind();
  assert.equal(searches, 2);
});

test('takeover input uses the parked grid before a collapsed pane has a preferred size', () => {
  const t = pane();
  t.p.preferredGrid = null;
  t.height(120, true);
  const p = componentFunctions(src, ['inputAtGrid', 'stableGrid', 'prepareTakeover'], {
    ...t.p, gridSync: {owner: 'none'}, inputGridSupported: true, readOnly: false, socketFactory: null, claimOnAttach: true,
  });
  assert.equal(p.inputAtGrid({user: true}).rows, 36);
});

test('a full redraw supersedes queued and hidden resize compacts', () => {
  const { p } = pane();
  const blocker = {lastFocus: () => 0, eligible: () => true, run: () => true};
  p.compactQueue.request(blocker);
  p.runResizeCompact();
  assert.equal(p.compactQueue.pending, 1);
  const frames: any[] = [];
  p.sendJson = (frame: any) => frames.push(frame);
  p.compactClient.run = () => { frames.push({lines: 64}); return false; };
  p.rebuildFromServer();
  p.compactQueue.done(blocker);
  assert.deepEqual(frames.map(f => f.lines), [4000]);
  p.compactDeferred = true;
  p.rebuildFromServer();
  assert.equal(p.compactDeferred, false);
});

test('a settled grid change cancels an earlier A-B-A resize compact', () => {
  const { p, height, advance, sent } = pane();
  let compacts = 0;
  p.compactClient.run = () => { compacts++; return false; };
  height(480); height(600); advance(65);
  assert.ok(p.resizeCompactTimer);
  height(490); advance(500);
  assert.deepEqual(sent, [29]);
  assert.equal(compacts, 0);
});

test('restoring the original width after a sliver clears horizontal overflow', () => {
  const { p } = pane();
  p.fit.proposeDimensions = () => ({ cols: Math.floor(p.container.clientWidth / 8), rows: 36 });
  const apply = p.applyGrid;
  p.applyGrid = (g: any) => { apply(g); p.horizontalOverflow = false; };
  p.container.clientWidth = 80;
  assert.equal(p.safeFit(), false);
  assert.equal(p.horizontalOverflow, true);
  p.container.clientWidth = 650;
  assert.equal(p.safeFit(), true);
  assert.equal(p.horizontalOverflow, false);
});

test('socket replacement releases the previous compact slot, while resize waits for its live reply', () => {
  const { p } = pane();
  p.compactClient.run = () => true;
  p.runResizeCompact();
  p.cancelResizeCompact();
  assert.equal(p.compactQueue.active, p.compactClient);
  p.cancelResizeCompact(true);
  assert.equal(p.compactQueue.active, null);
});

test('OT-05.07: Terminal parkEngine preserves 4,000-line scrollback and anchor; lost anchor surfaces gap and Restore history requests 4,000-line snapshot', () => {
  const lines = Array.from({ length: 4000 }, (_, i) => `Line ${i + 1}`);
  let viewportY = 795;
  let selection: { start: { x: number; y: number }; end: { x: number; y: number }; text: string } | null = {
    start: { x: 0, y: 799 },
    end: { x: 8, y: 799 },
    text: 'Line 800',
  };
  let curLines = [...lines];
  const term: Record<string, any> = {
    cols: 120,
    rows: 24,
    options: { scrollback: 4000 },
    textarea: { value: '' },
    buffer: {
      get active() {
        return {
          type: 'normal',
          get length() { return curLines.length; },
          get baseY() { return Math.max(0, curLines.length - 24); },
          get viewportY() { return viewportY; },
          getLine: (y: number) => (y >= 0 && y < curLines.length ? { length: 120, isWrapped: false, translateToString: () => curLines[y] } : undefined),
        };
      },
    },
    hasSelection: () => selection !== null,
    getSelection: () => selection?.text ?? '',
    getSelectionPosition: () => selection,
    scrollToLine: (y: number) => { viewportY = y; },
    select: (x: number, y: number, len: number) => {
      selection = { start: { x, y }, end: { x: x + len, y }, text: curLines[y]?.slice(x, x + len) ?? '' };
    },
    clearSelection: () => { selection = null; },
    resize() {},
    element: { remove() {} },
  };

  let parkedEntry: any = null;
  const sent: any[] = [];
  const p = componentFunctions(src, ['parkEngine', 'mirroring', 'applyPendingParkAnchor', 'restoreTrimmedHistory', 'dismissParkGap', 'rebuildFromServer'], {
    term,
    lastCols: 120,
    lastRows: 24,
    gridSync: { owner: 'self', owed: false, pty: { cols: 120, rows: 24 }, snapshotAsked: false },
    localReflowed: false,
    compactDeferred: false,
    connectedSid: 'sess-1',
    compactPending: false,
    connected: true,
    snapshotEpoch: 1,
    resyncPending: false,
    gpuClient: { lastFocus: 10 },
    autoFocus: false,
    flow: { hold() {} },
    writes: {},
    fit: {},
    search: {},
    sock: {},
    exitCode: null,
    preferDom: true,
    scrollback: 4000,
    composing: false,
    restoringSelection: false,
    pendingParkAnchor: null,
    parkGap: null,
    parkGapRestoring: false,
    PARK_SCROLLBACK,
    captureOrPreserveParkAnchor,
    parkScrollbackTarget,
    resolveParkAnchorRestore,
    dropWebgl() {},
    onTermBlur() {},
    onselection: () => {},
    updateScrollState() {},
    cancelResizeCompact() {},
    compactQueue: { cancel() {} },
    compactClient: {},
    wireParked() {},
    termPark: { put(_k: string, v: any) { parkedEntry = v; } },
    TermFlow: class {},
    flowSink() {},
    WriteQueue: class {},
    writeSink() {},
    canSendNow() {},
    invalidateFitCache() {},
    sendJson(frame: any) { sent.push(frame); },
  });

  // Parking keeps full 4,000-line scrollback (never shrinks to 500) and captures the line 800 anchor.
  p.parkEngine();
  assert.equal(term.options.scrollback, 4000);
  assert.ok(parkedEntry.parkAnchor);
  assert.equal(parkedEntry.parkAnchor.selection.text, 'Line 800');

  // Simulate budget trim dropping lines 1..3500 while parked, then adopting back.
  curLines = lines.slice(3500);
  p.term = term;
  p.connected = true;
  p.pendingParkAnchor = parkedEntry.parkAnchor;
  p.parkGap = { reason: 'budget', trimmedLines: 3500, lostSelection: false, lostViewport: false, anchorPreview: 'Line 800' };
  p.applyPendingParkAnchor(term, false);
  assert.equal(p.parkGap.lostSelection, true);
  assert.equal(p.parkGap.trimmedLines, 3500);
  assert.ok(p.pendingParkAnchor, 'anchor kept pending so Restore history can re-anchor after snapshot');

  // Clicking "Restore history" requests a 4,000-line snapshot from the daemon.
  p.restoreTrimmedHistory();
  assert.equal(p.parkGapRestoring, true);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].type, 'scrollback');
  assert.equal(sent[0].lines, 4000);

  // Snapshot arrives with full ordered 4,000 lines + new tail: line 800 recovers and gap clears.
  curLines = [...lines.slice(50), ...Array.from({ length: 50 }, (_, i) => `Line ${4001 + i}`)];
  p.applyPendingParkAnchor(term, true);
  assert.equal(p.parkGap, null);
  assert.equal(p.pendingParkAnchor, null);
  assert.equal(term.getSelection(), 'Line 800');
});
