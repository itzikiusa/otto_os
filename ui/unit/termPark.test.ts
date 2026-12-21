import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  captureOrPreserveParkAnchor,
  captureParkAnchor,
  createRuntimeTermPark,
  parkScrollbackTarget,
  parkedTerminalBytes,
  resolveParkAnchorRestore,
  restoreParkAnchor,
  RUNTIME_PARK_BUDGET_BYTES,
  RUNTIME_PARK_CAP,
  RUNTIME_PARK_CELL_BYTES,
  RUNTIME_PARK_SCROLLBACK,
  trimParkedTerminalScrollback,
  type AnchorTerminalLike,
  type ParkHistoryGap,
} from '../src/lib/components/termPark.ts';
import { PARK_BUDGET_BYTES, PARK_CAP, PARK_CELL_BYTES, PARK_SCROLLBACK, PARK_TTL_MS, TermPark } from '../src/lib/components/termPark.ts';
import { TermFlow, WriteQueue } from '../src/lib/components/termFlow.ts';
import type { WsTermFlowFrame } from '../src/lib/api/types.ts';
import { componentFunctions } from './componentFunctions.ts';

/** Fake timers: `advance(ms)` fires what came due. */
function timers() {
  let now = 0;
  let seq = 0;
  const live = new Map<number, { at: number; fn: () => void }>();
  const setT = (fn: () => void, ms: number) => {
    live.set(++seq, { at: now + ms, fn });
    return seq as unknown as ReturnType<typeof setTimeout>;
  };
  const clearT = (id: ReturnType<typeof setTimeout>) => void live.delete(id as unknown as number);
  const advance = (ms: number) => {
    now += ms;
    for (const [id, t] of [...live]) if (t.at <= now) {
      live.delete(id);
      t.fn();
    }
  };
  return { setT, clearT, advance, live: () => live.size };
}

test('park: take returns the parked value once and cancels its TTL', () => {
  const t = timers();
  const disposed: string[] = [];
  const park = new TermPark<string>((v) => disposed.push(v), 3, 1000, t.setT, t.clearT);
  park.put('s1', 'engine-1');
  assert.equal(park.size, 1);
  assert.equal(park.take('s1'), 'engine-1');
  assert.equal(park.take('s1'), null, 'the adopter owns it now');
  assert.equal(t.live(), 0, 'TTL timer cleared on adopt');
  t.advance(5000);
  assert.deepEqual(disposed, [], 'an adopted engine is never disposed by the lot');
});

test('park: LRU cap evicts (and disposes) the oldest parked engine', () => {
  const t = timers();
  const disposed: string[] = [];
  const park = new TermPark<string>((v) => disposed.push(v), 3, 60_000, t.setT, t.clearT);
  for (const k of ['a', 'b', 'c', 'd', 'e']) park.put(k, `eng-${k}`);
  assert.equal(park.size, 3);
  assert.deepEqual(disposed, ['eng-a', 'eng-b']);
  assert.equal(park.has('a'), false);
  assert.equal(park.take('e'), 'eng-e');
  assert.equal(t.live(), 2, 'one TTL timer per parked entry, none leaked');
});

test('park: TTL disposes an engine nobody came back for', () => {
  const t = timers();
  const disposed: string[] = [];
  const park = new TermPark<string>((v) => disposed.push(v), 3, 1000, t.setT, t.clearT);
  park.put('s', 'eng');
  t.advance(999);
  assert.equal(park.has('s'), true);
  t.advance(1);
  assert.equal(park.has('s'), false);
  assert.deepEqual(disposed, ['eng']);
});

test('park: re-parking a session disposes the older engine; a stale close cannot evict the newer one', () => {
  const t = timers();
  const disposed: string[] = [];
  const park = new TermPark<string>((v) => disposed.push(v), 3, 60_000, t.setT, t.clearT);
  park.put('s', 'old');
  park.put('s', 'new');
  assert.deepEqual(disposed, ['old']);
  park.evict('s', 'old'); // the old socket's late onclose
  assert.equal(park.take('s'), 'new');
});

test('park: bounds are the documented ones', () => {
  assert.equal(PARK_CAP, 12);
  assert.equal(PARK_TTL_MS, 5 * 60 * 1000, 'no longer than the daemon idle-suspend grace');
  assert.equal(PARK_SCROLLBACK, 4000, 'the daemon emulator depth (otto-pty EMULATOR_SCROLLBACK_LINES)');
  const pty = readFileSync(new URL('../../crates/otto-pty/src/lib.rs', import.meta.url), 'utf8');
  assert.match(pty, /pub const EMULATOR_SCROLLBACK_LINES: usize = 4000;/);
});

test('park → adopt keeps the credit stream: acks continue on the same tag through re-pointed sinks', () => {
  const lot: WsTermFlowFrame[] = [];
  const adopter: WsTermFlowFrame[] = [];
  const flow = new TermFlow((f) => adopter.push(f), () => 0);
  const inside: { n: number; done: () => void }[] = [];
  const q = new WriteQueue((b, done) => inside.push({ n: b.byteLength, done }), flow);
  flow.granted(1024 * 1024);
  const tag = flow.credit;
  q.push(new Uint8Array(64 * 1024), undefined, tag);
  // Park: the lot takes over the sinks while a slice is still inside xterm.
  flow.setSink((f) => lot.push(f));
  const parked: { n: number; done: () => void }[] = [];
  q.rebind((b, done) => parked.push({ n: b.byteLength, done }), () => true);
  inside.shift()!.done(); // the in-flight slice settles under the lot
  q.push(new Uint8Array(64 * 1024), undefined, tag);
  parked.shift()!.done();
  // Adopt: sinks move again; nothing restarts.
  flow.setSink((f) => adopter.push(f));
  q.rebind((b, done) => inside.push({ n: b.byteLength, done }), () => true);
  q.push(new Uint8Array(64 * 1024), undefined, tag);
  inside.shift()!.done();
  const acks = (fs: WsTermFlowFrame[]) => fs.filter((f) => f.type === 'ack').map((f) => (f as { bytes: number }).bytes);
  assert.deepEqual(acks(lot), [64 * 1024, 128 * 1024], 'acks while parked go through the lot');
  assert.deepEqual(acks(adopter), [192 * 1024], 'the adopter continues the cumulative count');
  assert.equal(flow.credit, tag, 'same credit stream');
  assert.equal(flow.pending, 0);
});

test('park: a byte budget evicts the oldest engines past it, keeping the newest (perf 01 N2)', () => {
  const t = timers();
  const disposed: string[] = [];
  const size = new Map<string, number>();
  const park = new TermPark<string>((v) => disposed.push(v), 12, 60_000, t.setT, t.clearT, (v) => size.get(v) ?? 0, 100);
  for (const [k, n] of [['a', 30], ['b', 30], ['c', 30]] as const) {
    size.set(k, n);
    park.put(k, k);
  }
  assert.equal(park.bytes, 90);
  assert.deepEqual(disposed, [], 'within budget: nothing goes');
  // A parked engine grows while it keeps parsing; the next put re-measures.
  size.set('b', 50);
  size.set('d', 30);
  park.put('d', 'd');
  // 30 + 50 + 30 + 30 = 140: `a` goes (110), still over → `b` goes (60).
  assert.deepEqual(disposed, ['a', 'b'], 'over budget → the least recently parked go first');
  assert.equal(park.bytes, 60);
  // One engine over the whole budget still parks (alone).
  size.set('huge', 500);
  park.put('huge', 'huge');
  assert.equal(park.size, 1);
  assert.equal(park.has('huge'), true);
});

test('park: the default budget holds ~5 worst-case (4000 × 200) engines, all PARK_CAP typical ones', () => {
  const worst = PARK_SCROLLBACK * 200 * PARK_CELL_BYTES;
  assert.equal(Math.floor(PARK_BUDGET_BYTES / worst), 5);
  const typical = 1500 * 120 * PARK_CELL_BYTES;
  assert.ok(typical * PARK_CAP <= PARK_BUDGET_BYTES, 'typical sessions fill every slot');
  const t = timers();
  const disposed: string[] = [];
  const park = new TermPark<string>((v) => disposed.push(v), PARK_CAP, PARK_TTL_MS, t.setT, t.clearT, () => worst);
  for (let i = 0; i < PARK_CAP; i++) park.put(`s${i}`, `s${i}`);
  assert.equal(park.size, 5);
  assert.ok(park.bytes <= PARK_BUDGET_BYTES);
  assert.deepEqual(disposed, ['s0', 's1', 's2', 's3', 's4', 's5', 's6']);
});

test('park: priorityOf keeps the most-recently-focused engine when a multi-pane unmount exceeds PARK_CAP', () => {
  const t = timers();
  const disposed: string[] = [];
  // Simulate 15 tiled panes unmounting in DOM order (s0..s14) where s0 was the
  // active/focused pane (highest lastFocus) and s1..s14 were never focused (0).
  const park = new TermPark<{ id: string; lastFocus: number }>(
    (v) => disposed.push(v.id),
    PARK_CAP,
    PARK_TTL_MS,
    t.setT,
    t.clearT,
    undefined,
    undefined,
    (v) => v.lastFocus,
  );
  park.put('s0', { id: 's0', lastFocus: 1000 });
  for (let i = 1; i < 15; i++) park.put(`s${i}`, { id: `s${i}`, lastFocus: 0 });
  assert.equal(park.size, PARK_CAP);
  assert.equal(park.has('s0'), true, 'focused pane must survive eviction even though it parked first');
  assert.deepEqual(disposed, ['s1', 's2', 's3'], 'oldest unfocused panes are evicted instead');
});


test('runtime parking holds 8-12 wide agent panes without evicting active panes and enforces strict budget', () => {
  const t = timers();
  const terminal = (cols: number, normal = 550, alternate = 50) => ({ cols, buffer: { normal: { length: normal }, alternate: { length: alternate } } });
  const disposed: string[] = [];
  const park = new TermPark<ReturnType<typeof terminal>>((_, id) => disposed.push(id),
    RUNTIME_PARK_CAP, 1000, t.setT, t.clearT, parkedTerminalBytes, RUNTIME_PARK_BUDGET_BYTES, undefined, true);
  const wide = terminal(200);
  assert.equal(RUNTIME_PARK_CAP, 12);
  assert.equal(RUNTIME_PARK_CELL_BYTES, 16);
  assert.equal(RUNTIME_PARK_BUDGET_BYTES, 64 * 1024 * 1024);
  assert.equal(parkedTerminalBytes(wide), 200 * 600 * RUNTIME_PARK_CELL_BYTES);
  // 12 wide 200-col agent panes (~22 MiB total) all survive without eviction.
  for (let i = 0; i < 12; i++) park.put(`a${i}`, terminal(200));
  assert.equal(park.size, 12);
  assert.deepEqual(disposed, [], '12 wide agent panes fit comfortably inside 64 MiB');
  // An oversized single pane (>64 MiB) is rejected without evicting existing panes.
  park.put('oversized', terminal(7000, 1000, 0));
  assert.deepEqual(disposed, ['oversized']);
  assert.equal(park.size, 12, 'a rejected pane does not evict another session');
  // Parked growth past the budget drops the oversized entry.
  const huge = terminal(100, 100, 0);
  park.clear();
  disposed.length = 0;
  park.put('grow', huge);
  huge.cols = 7000;
  huge.buffer.normal.length = 1000;
  park.enforceBudget('grow');
  assert.equal(park.size, 0);
  assert.equal(t.live(), 0);
});

/** Lightweight fake xterm buffer that mirrors xterm's ring-buffer scrollback,
 *  viewportY, and selection semantics for deterministic park/adopt tests. */
function makeFakeTerminal(cols = 120, rows = 24, initialScrollback = PARK_SCROLLBACK) {
  let scrollback = initialScrollback;
  let lines: string[] = [];
  let viewportY = 0;
  let selection: { start: { x: number; y: number }; end: { x: number; y: number }; text: string } | null = null;

  function enforceLimit() {
    const max = scrollback + rows;
    if (lines.length > max) {
      const dropped = lines.length - max;
      lines = lines.slice(dropped);
      viewportY = Math.max(0, Math.min(viewportY - dropped, Math.max(0, lines.length - rows)));
    }
  }

  const buffer = {
    normal: {
      get type() { return 'normal'; },
      get length() { return lines.length; },
      get baseY() { return Math.max(0, lines.length - rows); },
      get viewportY() { return viewportY; },
      getLine(y: number) {
        if (y < 0 || y >= lines.length) return undefined;
        const text = lines[y];
        return {
          length: cols,
          isWrapped: false,
          translateToString: () => text,
        };
      },
    },
    alternate: { length: 0 },
    get active() { return this.normal; },
  };

  const options = {
    get scrollback() { return scrollback; },
    set scrollback(next: number) {
      scrollback = next;
      enforceLimit();
    },
  };

  const term: AnchorTerminalLike & {
    rows: number;
    options: { scrollback: number };
    buffer: typeof buffer;
    appendLines: (more: string[]) => void;
    lines: () => string[];
  } = {
    cols,
    rows,
    options,
    buffer,
    hasSelection: () => selection !== null,
    getSelection: () => selection?.text ?? '',
    getSelectionPosition: () => selection ? { start: { ...selection.start }, end: { ...selection.end } } : undefined,
    scrollToLine(line: number) {
      viewportY = Math.max(0, Math.min(line, Math.max(0, lines.length - rows)));
    },
    select(col: number, row: number, length: number) {
      if (row < 0 || row >= lines.length || length <= 0) {
        selection = null;
        return;
      }
      const endOffset = col + length;
      const endRow = row + Math.floor(endOffset / cols);
      const endCol = endOffset % cols;
      const text = endRow === row
        ? (lines[row] ?? '').slice(col, endCol)
        : [
            (lines[row] ?? '').slice(col),
            ...lines.slice(row + 1, endRow),
            (lines[endRow] ?? '').slice(0, endCol),
          ].join('\n');
      selection = { start: { x: col, y: row }, end: { x: endCol, y: endRow }, text };
    },
    clearSelection() { selection = null; },
    appendLines(more: string[]) {
      const wasBottom = buffer.normal.baseY - viewportY <= 1;
      lines.push(...more);
      enforceLimit();
      if (wasBottom) viewportY = buffer.normal.baseY;
    },
    lines: () => [...lines],
  };

  return term;
}

test('OT-05.07: 4,000 numbered lines with line 800 selected survive park, new output, and adopt in order within budget', () => {
  const term = makeFakeTerminal(120, 24, PARK_SCROLLBACK);
  term.appendLines(Array.from({ length: 4000 }, (_, i) => `Line ${String(i + 1).padStart(4, '0')}`));

  // Scroll to line 795 and select line 800 (0-based row 799).
  term.scrollToLine(795);
  term.select(0, 799, 'Line 0800'.length);
  assert.equal(term.getSelection(), 'Line 0800');

  // Capture anchor before parking and keep full daemon scrollback (NOT shrunk to 500).
  const anchor = captureParkAnchor(term);
  assert.ok(anchor);
  assert.equal(anchor.atBottom, false);
  assert.equal(anchor.selection?.text, 'Line 0800');
  term.options.scrollback = parkScrollbackTarget(term.options.scrollback);
  assert.equal(term.options.scrollback, PARK_SCROLLBACK);
  term.clearSelection();

  // Park inside runtime budget (64 MiB): fits easily without trimming or eviction.
  const t = timers();
  const disposed: string[] = [];
  let trimmedCount = 0;
  const park = new TermPark<typeof term>(
    (_v, k) => disposed.push(k),
    RUNTIME_PARK_CAP,
    PARK_TTL_MS,
    t.setT,
    t.clearT,
    parkedTerminalBytes,
    RUNTIME_PARK_BUDGET_BYTES,
    undefined,
    true,
    (v) => {
      const n = trimParkedTerminalScrollback(v, RUNTIME_PARK_SCROLLBACK);
      trimmedCount += n;
      return n > 0;
    },
  );
  park.put('s1', term);
  assert.equal(trimmedCount, 0);
  assert.deepEqual(disposed, []);
  assert.ok(park.bytes <= RUNTIME_PARK_BUDGET_BYTES);

  // New output arrives while parked (120 lines), rolling lines 1..96 off the 4024-line buffer.
  term.appendLines(Array.from({ length: 120 }, (_, i) => `Line ${String(4001 + i).padStart(4, '0')}`));
  park.enforceBudget('s1');
  assert.ok(park.bytes <= RUNTIME_PARK_BUDGET_BYTES);

  // Adopt back and restore inspected line + selection.
  const adopted = park.take('s1');
  assert.equal(adopted, term);
  const res = restoreParkAnchor(adopted!, anchor);
  assert.equal(res.selectionRestored, true);
  assert.equal(res.viewportRestored, true);
  assert.equal(res.lostSelection, false);
  assert.equal(res.lostViewport, false);
  assert.equal(adopted!.getSelection(), 'Line 0800');

  // Verify chronological ordering around line 800 and newly arrived tail.
  const selPos = adopted!.getSelectionPosition()!;
  const all = adopted!.lines();
  assert.equal(all[selPos.start.y - 1], 'Line 0799');
  assert.equal(all[selPos.start.y], 'Line 0800');
  assert.equal(all[selPos.start.y + 1], 'Line 0801');
  assert.equal(all.at(-1), 'Line 4120');
});

test('OT-05.07: duplicate line text disambiguates by surrounding context when shifting across park', () => {
  const term = makeFakeTerminal(80, 20, PARK_SCROLLBACK);
  const lines = [
    ...Array.from({ length: 199 }, (_, i) => `head-${i}`),
    'marker-before-200',
    '---',
    'marker-after-200',
    ...Array.from({ length: 597 }, (_, i) => `mid-${i}`),
    'marker-before-800',
    '---',
    'marker-after-800',
    ...Array.from({ length: 200 }, (_, i) => `tail-${i}`),
  ];
  term.appendLines(lines);
  const targetRow = lines.indexOf('marker-before-800') + 1;
  term.scrollToLine(targetRow - 2);
  term.select(0, targetRow, 3);
  const anchor = captureParkAnchor(term);
  term.clearSelection();

  // Append more output so row indices shift.
  term.appendLines(Array.from({ length: 100 }, (_, i) => `extra-${i}`));
  const res = restoreParkAnchor(term, anchor);
  assert.equal(res.selectionRestored, true);
  const pos = term.getSelectionPosition()!;
  assert.equal(term.lines()[pos.start.y - 1], 'marker-before-800');
  assert.equal(term.lines()[pos.start.y + 1], 'marker-after-800');
});

test('OT-05.07: budget pressure trims lowest-priority parked pane first, stays within 64 MiB, and flags lost selection explicitly', () => {
  const t = timers();
  const disposed: string[] = [];
  const trimmedByKey = new Map<string, number>();

  interface Entry {
    term: ReturnType<typeof makeFakeTerminal>;
    lastFocus: number;
    anchor: ReturnType<typeof captureParkAnchor>;
  }

  const park = new TermPark<Entry>(
    (_v, k) => disposed.push(k),
    RUNTIME_PARK_CAP,
    PARK_TTL_MS,
    t.setT,
    t.clearT,
    (e) => parkedTerminalBytes(e.term),
    RUNTIME_PARK_BUDGET_BYTES,
    (e) => e.lastFocus,
    true,
    (e, k) => {
      const n = trimParkedTerminalScrollback(e.term, RUNTIME_PARK_SCROLLBACK);
      if (n > 0) trimmedByKey.set(k, (trimmedByKey.get(k) ?? 0) + n);
      return n > 0;
    },
  );

  // 6 wide 200-col × 4,000-line panes (~77 MiB raw) exceed the 64 MiB budget.
  for (let i = 0; i < 6; i++) {
    const term = makeFakeTerminal(200, 24, PARK_SCROLLBACK);
    term.appendLines(Array.from({ length: 4000 }, (_, n) => `P${i}-Line ${n + 1}`));
    term.scrollToLine(795);
    term.select(0, 799, `P${i}-Line 800`.length);
    const anchor = captureParkAnchor(term);
    term.clearSelection();
    park.put(`p${i}`, { term, lastFocus: (i + 1) * 100, anchor });
  }

  assert.ok(park.bytes <= RUNTIME_PARK_BUDGET_BYTES, `budget ${park.bytes} must stay <= 64 MiB`);
  assert.deepEqual(disposed, [], 'trimming scrollback avoids evicting live panes');
  assert.ok((trimmedByKey.get('p0') ?? 0) > 3000, 'lowest-priority pane p0 was trimmed');
  assert.equal(trimmedByKey.has('p5'), false, 'most recently focused pane p5 keeps full 4,000 lines');

  // Adopting p0 explicitly reports the lost selection rather than selecting a wrong line.
  const p0 = park.take('p0')!;
  const p0Res = restoreParkAnchor(p0.term, p0.anchor);
  assert.equal(p0Res.lostSelection, true);
  assert.equal(p0Res.lostViewport, true);
  assert.equal(p0.term.hasSelection(), false);

  // Adopting p5 still recovers line 800 intact.
  const p5 = park.take('p5')!;
  const p5Res = restoreParkAnchor(p5.term, p5.anchor);
  assert.equal(p5Res.selectionRestored, true);
  assert.equal(p5.term.getSelection(), 'P5-Line 800');
});

test('OT-05.07 (R2): production createRuntimeTermPark trims nonnumeric session IDs with numeric scrollback, actionable gap, and byte limit', () => {
  const t = timers();
  const disposed: string[] = [];
  interface ProdEntry {
    term: ReturnType<typeof makeFakeTerminal>;
    lastFocus: number;
    parkAnchor: ReturnType<typeof captureParkAnchor>;
    historyGap: ParkHistoryGap | null;
  }

  const park = createRuntimeTermPark<ProdEntry>((_v, k) => disposed.push(k), {
    setT: t.setT,
    clearT: t.clearT,
  });

  // 6 nonnumeric session IDs with 4,024-line buffers (200 cols × 4,024 lines ≈ 12.88 MiB each; 6 ≈ 77.3 MiB > 64 MiB).
  const ids = ['sid-A', 'sid-B', 'sid-C', 'sid-D', 'sid-E', 'sid-F'];
  for (let i = 0; i < ids.length; i++) {
    const sid = ids[i];
    const term = makeFakeTerminal(200, 24, PARK_SCROLLBACK);
    term.appendLines(Array.from({ length: 4024 }, (_, n) => `${sid}-Line ${String(n + 1).padStart(4, '0')}`));
    term.scrollToLine(795);
    term.select(0, 799, `${sid}-Line 0800`.length);
    const parkAnchor = captureParkAnchor(term);
    assert.equal(parkAnchor?.selection?.text, `${sid}-Line 0800`);
    term.clearSelection();
    park.put(sid, { term, lastFocus: (i + 1) * 1000, parkAnchor, historyGap: null });
  }

  // New output arrives while parked on the highest-priority pane.
  const latestEntry = park.take('sid-F')!;
  latestEntry.term.appendLines(Array.from({ length: 40 }, (_, n) => `sid-F-New ${n + 1}`));
  park.put('sid-F', latestEntry);

  assert.ok(park.bytes <= RUNTIME_PARK_BUDGET_BYTES, `final bytes ${park.bytes} must stay <= ${RUNTIME_PARK_BUDGET_BYTES}`);
  assert.deepEqual(disposed, [], 'trimming avoids evicting live panes');

  // Lowest-priority nonnumeric session sid-A was trimmed with NUMERIC scrollback and recorded a budget gap.
  const a = park.take('sid-A')!;
  assert.equal(typeof a.term.options.scrollback, 'number', 'scrollback must stay numeric, never sid-A');
  assert.equal(a.term.options.scrollback, RUNTIME_PARK_SCROLLBACK);
  assert.ok(a.historyGap, 'trimmed pane must record an actionable historyGap');
  assert.equal(a.historyGap.reason, 'budget');
  assert.ok(a.historyGap.trimmedLines > 3000);
  assert.equal(a.historyGap.anchorPreview, 'sid-A-Line 0800');

  const resolvedA = resolveParkAnchorRestore(a.term, a.parkAnchor!, a.historyGap, false);
  assert.equal(resolvedA.selectionRestored, false);
  assert.ok(resolvedA.nextGap);
  assert.equal(resolvedA.nextGap.reason, 'budget');
  assert.equal(resolvedA.nextGap.lostSelection, true);
  assert.ok(resolvedA.nextGap.trimmedLines > 3000);
  assert.ok(resolvedA.nextAnchor, 'anchor preserved so user can trigger full-history restore');

  // Highest-priority session sid-F stayed untrimmed and restores line 800 cleanly despite new output.
  const f = park.take('sid-F')!;
  assert.equal(f.term.options.scrollback, PARK_SCROLLBACK);
  assert.equal(f.historyGap, null);
  const resolvedF = resolveParkAnchorRestore(f.term, f.parkAnchor!, f.historyGap, false);
  assert.equal(resolvedF.selectionRestored, true);
  assert.equal(resolvedF.nextGap, null);
  assert.equal(f.term.getSelection(), 'sid-F-Line 0800');
});

test('OT-05.07 (R2-fix): normal → parked → alternate → adopted → normal retains and restores line 800 selection (and surfaces recovery if evicted)', () => {
  // Build a 4,000-line terminal supporting normal <-> alternate buffer switching and onBufferChange.
  const base = makeFakeTerminal(120, 24, PARK_SCROLLBACK);
  base.appendLines(Array.from({ length: 4000 }, (_, i) => `Line ${String(i + 1).padStart(4, '0')}: payload`));

  let activeKind: 'normal' | 'alternate' = 'normal';
  const bufferListeners = new Set<(buf: { type: string }) => void>();
  const altLines = Array.from({ length: 24 }, (_, i) => `ALT-${i}`);
  const altBuffer = {
    get type() { return 'alternate'; },
    get length() { return altLines.length; },
    get baseY() { return 0; },
    get viewportY() { return 0; },
    getLine(y: number) {
      if (y < 0 || y >= altLines.length) return undefined;
      return { length: 120, isWrapped: false, translateToString: () => altLines[y] };
    },
  };
  const dualBuffer = {
    normal: base.buffer.normal,
    alternate: altBuffer,
    get active() { return activeKind === 'normal' ? this.normal : this.alternate; },
    onBufferChange(fn: (buf: { type: string }) => void) {
      bufferListeners.add(fn);
      return { dispose: () => { bufferListeners.delete(fn); } };
    },
  };
  const setBuffer = (next: 'normal' | 'alternate') => {
    activeKind = next;
    for (const fn of [...bufferListeners]) fn(dualBuffer.active);
  };

  const term = Object.assign({}, base, {
    buffer: dualBuffer,
    textarea: { value: '', addEventListener() {}, removeEventListener() {} },
    registerLinkProvider: () => ({ dispose() {} }),
    attachCustomKeyEventHandler() {},
    onData: () => ({ dispose() {} }),
    onSelectionChange: () => ({ dispose() {} }),
    onBinary: () => ({ dispose() {} }),
    onScroll: () => ({ dispose() {} }),
    onBell: () => ({ dispose() {} }),
    onRender: () => ({ dispose() {} }),
  });

  // 1. Select line 800 in normal buffer and park.
  term.scrollToLine(795);
  term.select(0, 799, 'Line 0800: payload'.length);
  assert.equal(term.getSelection(), 'Line 0800: payload');
  const captured = captureOrPreserveParkAnchor(term, null);
  assert.equal(captured?.selection?.text, 'Line 0800: payload');
  term.clearSelection();
  assert.equal(term.hasSelection(), false);

  // 2. While parked, the running program enters the alternate screen.
  setBuffer('alternate');
  assert.equal(term.buffer.active.type, 'alternate');

  // 3. Adopt while alternate screen is still active via Terminal.svelte's real bindTerm + applyPendingParkAnchor.
  const selections: string[] = [];
  let scrollUpdates = 0;
  const ctx = componentFunctions(
    new URL('../src/lib/components/Terminal.svelte', import.meta.url),
    ['applyPendingParkAnchor', 'bindTerm'],
    {
      term,
      pendingParkAnchor: captured,
      parkGap: null,
      restoringSelection: false,
      composing: false,
      claimOnAttach: false,
      search: null,
      keyLat: null,
      commands: undefined,
      hasMarks: false,
      hoveredLink: null,
      termBindings: null,
      keyContext: { terminalFocused: false, openFind: null },
      document: { activeElement: null },
      resolveParkAnchorRestore,
      onselection: (text: string) => selections.push(text),
      updateScrollState: () => { scrollUpdates++; },
      makeLinkProvider: () => ({}),
      termKeyHandler: () => true,
      onTermData: () => {},
      onTermSelection: () => {},
      onTermBinary: () => {},
      triggerBellPulse: () => {},
      guardSelection: () => () => {},
      bindLinkOwner: () => ({ dispose() {} }),
      localFileContext: () => ({ allowed: false }),
      activateLink: () => {},
      hoverTerminalLink: () => {},
      claimUrlPress: () => () => {},
      onCompStart: () => {},
      onCompEnd: () => {},
      onTermFocus: () => {},
      onTermBlur: () => {},
      cancelHoverProbe: () => {},
      openFind: () => {},
    },
  );

  const readParkGap = (): ParkHistoryGap | null => ctx.parkGap;
  ctx.bindTerm();
  ctx.applyPendingParkAnchor(term, false);

  // Alternate screen is active: anchor MUST be retained, not discarded or falsely flagged lost.
  assert.ok(ctx.pendingParkAnchor, 'normal-buffer anchor must be retained while alternate screen is active');
  assert.equal(readParkGap(), null);
  assert.equal(term.hasSelection(), false);

  // Re-parking again while still on alternate screen preserves the deferred normal-buffer anchor.
  assert.equal(captureOrPreserveParkAnchor(term, ctx.pendingParkAnchor), ctx.pendingParkAnchor);

  // 4. Program exits alternate screen and returns to normal buffer: onBufferChange restores line 800!
  setBuffer('normal');
  assert.equal(term.getSelection(), 'Line 0800: payload');
  assert.equal(ctx.pendingParkAnchor, null, 'anchor clears once normal buffer restores it');
  assert.equal(readParkGap(), null);
  assert.equal(selections.at(-1), 'Line 0800: payload');
  assert.ok(scrollUpdates >= 2);

  // 5. Recovery path: if line 800 was evicted while in alternate screen, returning to normal flags lostSelection.
  term.clearSelection();
  ctx.pendingParkAnchor = captured;
  setBuffer('alternate');
  ctx.applyPendingParkAnchor(term, false);
  assert.ok(ctx.pendingParkAnchor, 'still deferred while on alternate');
  // Evict line 800 from the normal buffer before returning.
  base.options.scrollback = RUNTIME_PARK_SCROLLBACK;
  setBuffer('normal');
  assert.equal(term.hasSelection(), false);
  assert.ok(readParkGap()?.lostSelection, 'returning to normal after eviction surfaces recovery gap');
  assert.ok(ctx.pendingParkAnchor, 'anchor kept until user triggers Restore history');
});
