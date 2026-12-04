import test from 'node:test';
import assert from 'node:assert/strict';
import type { BrowserNetworkEntry } from '../src/lib/api/types.ts';
import {
  armFrameDeadline,
  clampToFit,
  FIRST_FRAME_DEADLINE_MS,
  isNearBottom,
  isOnScreen,
  mergeNetwork,
  watchOnScreen,
} from '../src/modules/browser/live/liveHelpers.ts';
import { clientToPage } from '../src/modules/browser/live/geometry.ts';
import { backingSize } from '../src/modules/browser/live/canvasDraw.ts';
import { simStateLabel } from '../src/modules/browser/simulators/simGeometry.ts';

function fakeEnv() {
  const listeners = new Set<() => void>();
  const doc = {
    hidden: false,
    addEventListener: (_t: 'visibilitychange', cb: () => void) => listeners.add(cb),
    removeEventListener: (_t: 'visibilitychange', cb: () => void) => listeners.delete(cb),
  };
  let ioCb: ((e: { isIntersecting: boolean }[]) => void) | null = null;
  let disconnected = false;
  class IO {
    constructor(cb: (e: { isIntersecting: boolean }[]) => void) { ioCb = cb; }
    observe(): void {}
    disconnect(): void { disconnected = true; }
  }
  return {
    doc,
    IO,
    setHidden(h: boolean) { doc.hidden = h; for (const l of listeners) l(); },
    intersect(v: boolean) { ioCb?.([{ isIntersecting: v }]); },
    listenerCount: () => listeners.size,
    disconnected: () => disconnected,
  };
}

test('isOnScreen needs a shown document AND an intersecting surface', () => {
  assert.equal(isOnScreen(false, true), true);
  assert.equal(isOnScreen(true, true), false);
  assert.equal(isOnScreen(false, false), false);
});

test('watchOnScreen reports each on/off edge once (hidden tab and off-screen pane)', () => {
  const env = fakeEnv();
  const seen: boolean[] = [];
  const stop = watchOnScreen({} as Element, (on) => seen.push(on), env.doc, env.IO);
  assert.deepEqual(seen, [], 'starts assumed visible: no event');
  env.setHidden(true);
  env.setHidden(true);
  assert.deepEqual(seen, [false]);
  env.intersect(false); // still off: no duplicate
  env.setHidden(false); // shown, but the pane is off-screen
  assert.deepEqual(seen, [false]);
  env.intersect(true);
  assert.deepEqual(seen, [false, true]);
  env.intersect(false); // kept-alive pane hidden under display:none
  assert.deepEqual(seen, [false, true, false]);
  stop();
  assert.equal(env.listenerCount(), 0);
  assert.equal(env.disconnected(), true);
});

test('watchOnScreen reports a document already hidden at start', () => {
  const env = fakeEnv();
  env.doc.hidden = true;
  const seen: boolean[] = [];
  watchOnScreen({} as Element, (on) => seen.push(on), env.doc, env.IO);
  assert.deepEqual(seen, [false]);
});

test('first-frame deadline arms only while live, frameless and shown', () => {
  assert.equal(FIRST_FRAME_DEADLINE_MS, 15_000);
  assert.equal(armFrameDeadline('live', false, false), true);
  assert.equal(armFrameDeadline('live', true, false), false, 'a painted frame disarms it');
  assert.equal(armFrameDeadline('live', false, true), false, 'a hidden view decodes nothing');
  assert.equal(armFrameDeadline('connecting', false, false), false);
  assert.equal(armFrameDeadline('reconnecting', false, false), false);
});

test('clampToFit moves a letterbox release onto the picture edge, which then maps to the page', () => {
  const box = { left: 100, top: 50, width: 400, height: 400 };
  const image = { width: 800, height: 400 }; // fits as 400×200, centred at y 150..350
  const frame = { device_width: 800, device_height: 400 };
  const below = { x: 300, y: 440 }; // bottom letterbox bar
  assert.equal(clientToPage(below, box, image, frame), null, 'unclamped: dropped');
  const c = clampToFit(below, box, image);
  assert.deepEqual(c, { x: 300, y: 350 });
  assert.deepEqual(clientToPage(c, box, image, frame), { x: 400, y: 400 });
  assert.deepEqual(clampToFit({ x: 0, y: 0 }, box, image), { x: 100, y: 150 }, 'outside the box: top-left corner');
  assert.deepEqual(clampToFit({ x: 250, y: 200 }, box, image), { x: 250, y: 200 }, 'inside: unchanged');
});

const net = (request_id: string, status: number | null = null) =>
  ({ request_id, status, url: 'https://x/' + request_id, method: 'GET', failed: false }) as unknown as BrowserNetworkEntry;

test('mergeNetwork replaces updates in place, appends new requests, keeps the newest cap', () => {
  const list = [net('a'), net('b')];
  const out = mergeNetwork(list, [net('b', 200), net('c'), net('c', 404)]);
  assert.deepEqual(out.map((n) => [n.request_id, n.status]), [['a', null], ['b', 200], ['c', 404]]);
  assert.equal(list[1].status, null, 'input list untouched');
  const capped = mergeNetwork([net('1'), net('2')], [net('3'), net('2', 500)], 2);
  assert.deepEqual(capped.map((n) => [n.request_id, n.status]), [['2', 500], ['3', null]]);
});

test('isNearBottom: within 8px follows, farther up stops', () => {
  assert.equal(isNearBottom({ scrollHeight: 1000, clientHeight: 200, scrollTop: 800 }), true);
  assert.equal(isNearBottom({ scrollHeight: 1000, clientHeight: 200, scrollTop: 792 }), true);
  assert.equal(isNearBottom({ scrollHeight: 1000, clientHeight: 200, scrollTop: 791 }), false);
});

test('backingSize never draws the picture above the source pixels, keeping the box aspect', () => {
  // A 400×300 frame on a 1000×750 pane at 2×: the contained picture would be 5× upscaled.
  assert.deepEqual(backingSize({ width: 1000, height: 750 }, 2, { width: 400, height: 300 }), { width: 400, height: 300 });
  // Letterboxed: the box aspect is kept (the CSS size stays the box).
  assert.deepEqual(backingSize({ width: 1000, height: 500 }, 2, { width: 400, height: 400 }), { width: 800, height: 400 });
  // A source bigger than the pane: plain DPR size.
  assert.deepEqual(backingSize({ width: 500, height: 400 }, 2, { width: 2560, height: 1600 }), { width: 1000, height: 800 });
});

test('simStateLabel maps device states to words', () => {
  assert.equal(simStateLabel('booted'), 'Running');
  assert.equal(simStateLabel('shutdown'), 'Off');
  assert.equal(simStateLabel('booting'), 'Starting');
  assert.equal(simStateLabel('shutting_down'), 'Stopping');
  assert.equal(simStateLabel('creating_new_device'), 'Creating new device');
  assert.equal(simStateLabel('unknown'), 'Unknown');
});
