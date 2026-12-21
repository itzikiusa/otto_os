import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { initialPosition } from '../src/lib/conversationPosition.ts';
import * as follow from '../src/modules/threads/runtime/follow.ts';

function reader() {
  const panes = new Map<string, { top: number; pinned: boolean }>();
  const timers = new Map<number, () => void>();
  const scroller = Object.assign(new EventTarget(), {
    isConnected: true, scrollTop: 0, scrollHeight: 1500, clientHeight: 500, clientWidth: 600,
    dataset: {}, querySelector: () => null, hasAttribute: () => true, focus() {},
  });
  const win = Object.assign(new EventTarget(), {
    setTimeout(cb: () => void) { timers.set(1, cb); return 1; },
  });
  const agent = 'owner\nagents\n"left"';
  const threads = 'owner\nthreads\nnull';
  const path = new URL('../src/modules/threads/runtime/RuntimeFollow.svelte', import.meta.url);
  const s = componentFunctions(path, ['trackScroll', 'jump', 'pin'], {
    ...follow, reading: {pause:false}, scroller, window: win, performance, clearTimeout: (n: number) => timers.delete(n),
    runtimeViews: {
      saveScroll(_: string, top: number, pinned: boolean, scope: string) { panes.set(scope, { top, pinned }); },
      getSavedScrollState: () => null,
    },
    WheelEvent: Event, ResizeObserver: class { observe() {} disconnect() {} },
    untrack: (fn: () => unknown) => fn(), sessionId: 'session', readingScope: agent,
    pinFrame: 0, anchor: null, cancelRestore() {}, lastTop: 0, atBottom: true, unseen: 0, hasNewer: false,
    cancelAnimationFrame() {}, captureReadingAnchor: () => ({ id: 'first' }), consumePendingScroll() {},
  });
  const stop = s.trackScroll();
  scroller.dispatchEvent(new Event('wheel'));
  scroller.scrollTop = 0;
  scroller.dispatchEvent(new Event('scroll'));
  return { s, stop, timers, firstOpen: () => initialPosition(panes, threads, p => p) };
}

test('Agents → Home → Threads inherits a reader scroll before the old pane is unmounted', () => {
  const { stop, firstOpen } = reader();
  assert.deepEqual(firstOpen(), { top: 0, pinned: false });
  stop();
});

test('Jump to latest cannot be undone by a delayed pre-jump position save', () => {
  const { s, stop, timers, firstOpen } = reader();
  s.jump();
  timers.forEach(cb => cb());
  assert.equal(firstOpen()?.pinned, true);
  stop();
});
