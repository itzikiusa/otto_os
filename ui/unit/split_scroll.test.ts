/// <reference lib="dom" />
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  attachTermWheel,
  classifyWheelIntent,
  computeScrollbarShift,
  syncViewportScroll,
  VERTICAL_LOCK_MS,
  wheelDeltaLines,
} from '../src/lib/components/termWheel.ts';

interface FakeEvent {
  type: string;
  deltaX?: number;
  deltaY?: number;
  deltaMode?: number;
  ctrlKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
  metaKey?: boolean;
  clientX?: number;
  clientY?: number;
  target?: unknown;
  defaultPrevented: boolean;
  stopped: boolean;
  preventDefault(): void;
  stopPropagation(): void;
}

function makeWheel(init: Partial<FakeEvent> = {}): FakeEvent {
  const ev: FakeEvent = {
    type: 'wheel',
    deltaX: 0,
    deltaY: 0,
    deltaMode: 0,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    metaKey: false,
    clientX: 40,
    clientY: 40,
    target: null,
    defaultPrevented: false,
    stopped: false,
    preventDefault() {
      ev.defaultPrevented = true;
    },
    stopPropagation() {
      ev.stopped = true;
    },
    ...init,
  };
  return ev;
}

function makeHost(clientWidth: number, scrollWidth: number, scrollLeft = 0) {
  const props = new Map<string, string>();
  const listeners = new Map<string, { fn: (e: unknown) => void; capture: boolean }[]>();
  const host = {
    clientWidth,
    scrollWidth,
    scrollLeft,
    style: {
      setProperty(k: string, v: string) {
        props.set(k, v);
      },
      removeProperty(k: string) {
        props.delete(k);
      },
      getPropertyValue(k: string) {
        return props.get(k) ?? '';
      },
    },
    addEventListener(type: string, fn: (e: unknown) => void, opts?: boolean | AddEventListenerOptions) {
      const capture = typeof opts === 'boolean' ? opts : !!opts?.capture;
      const list = listeners.get(type) ?? [];
      list.push({ fn, capture });
      listeners.set(type, list);
    },
    removeEventListener(type: string, fn: (e: unknown) => void, opts?: boolean | EventListenerOptions) {
      const capture = typeof opts === 'boolean' ? opts : !!opts?.capture;
      const list = listeners.get(type);
      if (!list) return;
      listeners.set(
        type,
        list.filter((l) => l.fn !== fn || l.capture !== capture),
      );
    },
    emit(type: string, ev: unknown, phase: 'capture' | 'bubble' = 'bubble') {
      const wantCapture = phase === 'capture';
      for (const l of listeners.get(type) ?? []) {
        if (l.capture === wantCapture) l.fn(ev);
      }
    },
    listenerCount(type: string) {
      return (listeners.get(type) ?? []).length;
    },
  };
  return host;
}

test('computeScrollbarShift pins vertical scrollbar flush to visible right edge in narrow split/tiled panes', () => {
  // Regular wide pane: no horizontal overflow -> no shift.
  assert.equal(computeScrollbarShift(928, 928, 0), 0);
  // Narrow tiled/split pane (456px host, 495px xterm): shift -39px left into view.
  assert.equal(computeScrollbarShift(456, 495, 0), -39);
  // Partially panned horizontally: shift tracks scrollLeft.
  assert.equal(computeScrollbarShift(456, 495, 20), -19);
  // Panned all the way right: shift returns to 0 (never positive).
  assert.equal(computeScrollbarShift(456, 495, 39), 0);
  assert.equal(computeScrollbarShift(456, 495, 50), 0);
  // Unlaid-out host (0 width): safe 0.
  assert.equal(computeScrollbarShift(0, 495, 0), 0);
});

test('classifyWheelIntent keeps diagonal trackpad scrolling vertical in narrow split/tiled panes', () => {
  assert.equal(classifyWheelIntent(0, 0, true, false), 'none');
  assert.equal(classifyWheelIntent(0, -12, true, false), 'vertical');
  assert.equal(classifyWheelIntent(3, -10, true, false), 'vertical');
  // WebKit diagonal trackpad wobble (|dx| slightly > |dy|) must stay vertical!
  assert.equal(classifyWheelIntent(5, -4, true, false), 'vertical');
  // Mid-gesture vertical lock keeps even steeper diagonal jitter vertical.
  assert.equal(classifyWheelIntent(14, -4, true, true), 'vertical');
  // Deliberate horizontal swipe outside vertical lock pans horizontally.
  assert.equal(classifyWheelIntent(20, -4, true, false), 'horizontal');
  assert.equal(classifyWheelIntent(25, 0, true, false), 'horizontal');
  // Wide pane without horizontal overflow never routes to horizontal.
  assert.equal(classifyWheelIntent(25, 0, false, false), 'none');
  assert.equal(classifyWheelIntent(25, -2, false, false), 'vertical');
});

test('wheelDeltaLines converts pixel/line/page deltas and resets remainder on reversal', () => {
  const s1 = wheelDeltaLines(-8, 0, 16, 20, 0);
  assert.equal(s1.lines, 0);
  assert.equal(s1.accum, -0.5);
  const s2 = wheelDeltaLines(-10, 0, 16, 20, s1.accum);
  assert.equal(s2.lines, -1);
  // Reversing direction clears opposite-sign remainder immediately.
  const s3 = wheelDeltaLines(16, 0, 16, 20, s2.accum);
  assert.equal(s3.lines, 1);
  assert.equal(s3.accum, 0);
  // Line & page delta modes.
  assert.equal(wheelDeltaLines(-3, 1, 16, 20, 0).lines, -3);
  assert.equal(wheelDeltaLines(-1, 2, 16, 20, 0).lines, -19);
});

test('syncViewportScroll resets xterm 6 _latestYDisp and repositions scrollableElement after adopt/resize', () => {
  const calls: string[] = [];
  const vp = {
    _latestYDisp: 120 as number | undefined,
    _sync(ydisp?: number) {
      calls.push(`sync:${ydisp}:${vp._latestYDisp}`);
    },
    scrollToLine(line: number, suppress?: boolean) {
      calls.push(`scrollToLine:${line}:${suppress}`);
    },
  };
  const fakeTerm = {
    buffer: { active: { viewportY: 120 } },
    _core: { _viewport: vp },
  };
  syncViewportScroll(fakeTerm as never);
  assert.deepEqual(calls, ['sync:120:undefined', 'scrollToLine:120:true']);
});

test('attachTermWheel prevents WebKit diagonal hijack, contains boundary scroll, and pins scrollbar', () => {
  let nowMs = 1000;
  const host = makeHost(456, 495, 0);
  const scrolled: number[] = [];
  const forwarded: unknown[] = [];
  const scNode = { contains: (n: unknown) => n === scTarget };
  const scTarget = {};
  const marginTarget = {};
  const xtermEl = {
    contains: (n: unknown) => n === scTarget,
    querySelector: (sel: string) => (sel === '.xterm-scrollable-element' ? scNode : null),
    dispatchEvent: (ev: unknown) => {
      forwarded.push(ev);
      return true;
    },
  };
  const term = {
    rows: 20,
    element: xtermEl,
    buffer: { active: { type: 'normal', viewportY: 100 } },
    modes: { mouseTrackingMode: 'none' },
    _core: { _renderService: { dimensions: { css: { cell: { height: 16 } } } } },
    scrollLines: (n: number) => scrolled.push(n),
  };

  const ctl = attachTermWheel({
    host: host as unknown as HTMLElement,
    getTerm: () => term as never,
    isReadOnly: () => false,
    now: () => nowMs,
  });

  // Initial mount pins scrollbar into visible host box.
  assert.equal(host.style.getPropertyValue('--term-vbar-x'), '-39px');

  // 1. Diagonal trackpad scroll (|dx| > |dy|, < 2x) dropped by xterm's scrollPredominantAxis
  //    -> prevented, stops propagation, and forwards vertical scrollLines!
  const diag = makeWheel({ deltaX: 20, deltaY: -16, target: scTarget });
  host.emit('wheel', diag, 'capture');
  host.emit('wheel', diag, 'bubble');
  assert.equal(diag.defaultPrevented, true);
  assert.equal(diag.stopped, true);
  assert.deepEqual(scrolled, [-1]);

  // 2. Boundary overshoot (vertical inside scrollable element, xterm left !defaultPrevented):
  // prevented so .tiled cannot hijack scroll, and NOT double-scrolled.
  const bound = makeWheel({ deltaX: 0, deltaY: 32, target: scTarget });
  host.emit('wheel', bound, 'capture');
  host.emit('wheel', bound, 'bubble');
  assert.equal(bound.defaultPrevented, true);
  assert.equal(bound.stopped, true);
  assert.deepEqual(scrolled, [-1]);

  // 3. Dead-margin wheel hit (below last terminal row on .term-host): scrolls terminal.
  const margin = makeWheel({ deltaX: 0, deltaY: -32, target: marginTarget });
  host.emit('wheel', margin, 'capture');
  host.emit('wheel', margin, 'bubble');
  assert.equal(margin.defaultPrevented, true);
  assert.deepEqual(scrolled, [-1, -2]);

  // 4. Mid-gesture steep diagonal wobble (|dx| >= 2*|dy|) within VERTICAL_LOCK_MS stays vertical!
  nowMs += VERTICAL_LOCK_MS - 50;
  const wobble = makeWheel({ deltaX: 36, deltaY: -16, target: scTarget });
  host.emit('wheel', wobble, 'capture');
  host.emit('wheel', wobble, 'bubble');
  assert.equal(wobble.defaultPrevented, true);
  assert.deepEqual(scrolled, [-1, -2, -1]);

  // 5. After vertical lock expires, deliberate horizontal pan passes through & scroll updates scrollbar pin.
  nowMs += VERTICAL_LOCK_MS + 50;
  const horiz = makeWheel({ deltaX: 30, deltaY: 0, target: scTarget });
  host.emit('wheel', horiz, 'capture');
  host.emit('wheel', horiz, 'bubble');
  assert.equal(horiz.defaultPrevented, false);
  host.scrollLeft = 20;
  host.emit('scroll', {}, 'bubble');
  assert.equal(host.style.getPropertyValue('--term-vbar-x'), '-19px');

  // 6. Pinch-to-zoom (ctrlKey) is never blocked.
  const pinch = makeWheel({ deltaY: -20, ctrlKey: true, target: scTarget });
  host.emit('wheel', pinch, 'capture');
  host.emit('wheel', pinch, 'bubble');
  assert.equal(pinch.defaultPrevented, false);

  // 7. Alt-screen / mouse-tracking mode: dead-margin wheel forwards synthetic wheel to term.element.
  term.modes.mouseTrackingMode = 'sgr';
  const origWheelEvent = globalThis.WheelEvent;
  (globalThis as unknown as { WheelEvent: unknown }).WheelEvent = class {
    type: string;
    init: unknown;
    constructor(type: string, init: unknown) {
      this.type = type;
      this.init = init;
    }
  };
  try {
    const altMargin = makeWheel({ deltaY: -60, target: marginTarget });
    host.emit('wheel', altMargin, 'capture');
    host.emit('wheel', altMargin, 'bubble');
    assert.equal(altMargin.defaultPrevented, true);
    assert.equal(forwarded.length, 1);
  } finally {
    (globalThis as unknown as { WheelEvent: unknown }).WheelEvent = origWheelEvent;
  }

  // Cleanup removes listeners and CSS custom property.
  ctl.destroy();
  assert.equal(host.listenerCount('wheel'), 0);
  assert.equal(host.listenerCount('scroll'), 0);
  assert.equal(host.style.getPropertyValue('--term-vbar-x'), '');
});

test('attachTermWheel tracks capture-phase vertical scrolls even when xterm stops propagation', () => {
  let nowMs = 500;
  const host = makeHost(456, 495, 0);
  const scrolled: number[] = [];
  const scTarget = {};
  const scNode = { contains: (n: unknown) => n === scTarget };
  const term = {
    rows: 20,
    element: { contains: () => true, querySelector: () => scNode, dispatchEvent: () => true },
    buffer: { active: { type: 'normal', viewportY: 80 } },
    modes: { mouseTrackingMode: 'none' },
    _core: { _renderService: { dimensions: { css: { cell: { height: 16 } } } } },
    scrollLines: (n: number) => scrolled.push(n),
  };

  const ctl = attachTermWheel({
    host: host as unknown as HTMLElement,
    getTerm: () => term as never,
    isReadOnly: () => false,
    now: () => nowMs,
  });

  // Frame 1: xterm consumes pure vertical scroll in bubble (never reaches host bubble),
  // so only capture phase sees it.
  host.emit('wheel', makeWheel({ deltaX: 0, deltaY: -20, target: scTarget }), 'capture');

  // Frame 2 (50ms later): steep diagonal jitter reaches host bubble because xterm dropped it.
  // Must stay locked to vertical rather than letting WebKit latch horizontal scroll.
  nowMs += 50;
  const jitter = makeWheel({ deltaX: 40, deltaY: -16, target: scTarget });
  host.emit('wheel', jitter, 'capture');
  host.emit('wheel', jitter, 'bubble');
  assert.equal(jitter.defaultPrevented, true);
  assert.deepEqual(scrolled, [-1]);

  ctl.destroy();
});

test('attachTermWheel never forwards synthetic mouse wheel to read-only viewers', () => {
  const host = makeHost(456, 495, 0);
  let dispatched = 0;
  const term = {
    rows: 20,
    element: { contains: () => false, querySelector: () => null, dispatchEvent: () => { dispatched++; return true; } },
    buffer: { active: { type: 'alternate', viewportY: 0 } },
    modes: { mouseTrackingMode: 'sgr' },
    scrollLines: () => assert.fail('must not call scrollLines in alt screen'),
  };
  const ctl = attachTermWheel({
    host: host as unknown as HTMLElement,
    getTerm: () => term as never,
    isReadOnly: () => true,
  });
  const ev = makeWheel({ deltaY: -60, target: {} });
  host.emit('wheel', ev, 'capture');
  host.emit('wheel', ev, 'bubble');
  assert.equal(ev.defaultPrevented, true);
  assert.equal(dispatched, 0);
  ctl.destroy();
});
