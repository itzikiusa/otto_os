import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

test('pane width skips height changes, coalesces resizes and forgets stale frames', () => {
  type Size = { contentRect: { width: number; height: number } };
  let notify!: (entries: Size[]) => void;
  let disconnected = false;
  let frame: (() => void) | undefined;
  const { observeRowWidth } = loadSource(new URL('../src/lib/components/side/observeRowWidth.ts', import.meta.url), {}, {
    ResizeObserver: class {
      constructor(callback: typeof notify) { notify = callback; }
      observe() {}
      disconnect() { disconnected = true; }
    },
    requestAnimationFrame(callback: () => void) {
      assert.equal(frame, undefined);
      frame = callback;
      return 0;
    },
    cancelAnimationFrame(id: number) {
      assert.equal(id, 0);
      frame = undefined;
    },
  });
  const row = { clientWidth: 815 };
  const widths: number[] = [];
  const size = observeRowWidth(row, (w: number) => widths.push(w));
  const resize = (width: number, height = 248) => notify([{ contentRect: { width, height } }]);
  function paint() {
    const callback = frame;
    frame = undefined;
    assert.ok(callback);
    callback();
  }

  resize(815, 116);
  resize(815, 467.83);
  assert.equal(frame, undefined);
  assert.deepEqual(widths, [815]);

  resize(780);
  resize(810);
  assert.deepEqual(widths, [815]);
  paint();
  assert.deepEqual(widths, [815, 810]);
  resize(0);
  resize(810);
  paint();
  assert.deepEqual(widths, [815, 810]);

  resize(769);
  row.clientWidth = 920;
  size.measure();
  paint();
  assert.deepEqual(widths, [815, 810, 920]);
  resize(0);
  paint();
  assert.deepEqual(widths, [815, 810, 920, 0]);
  resize(815);
  size.destroy();
  assert.ok(disconnected);
  assert.equal(frame, undefined);
});
