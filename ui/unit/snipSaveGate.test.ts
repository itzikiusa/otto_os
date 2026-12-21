import { test } from 'node:test';
import assert from 'node:assert/strict';
import { _pendingEncodeCount, annosHash, flatten, uploadNeeded, type Anno } from '../src/modules/snip/annotations.ts';

const rect = (id: number, x2 = 40): Anno => ({
  id,
  tool: 'rect',
  x1: 0,
  y1: 0,
  x2,
  y2: 30,
  color: '#e5484d',
  stroke: 3,
  font: 16,
});

/** The editor's copy loop, minus the canvas: flatten + upload only when the
 *  gate says the annotations changed since the last successful save. */
function simulate(states: Anno[][]): number {
  let saved = annosHash([]);
  let uploads = 0;
  for (const annos of states) {
    const next = uploadNeeded(annos, saved);
    if (next === null) continue;
    uploads += 1;
    saved = next;
  }
  return uploads;
}

test('an unchanged annotation list makes zero uploads', () => {
  // Opening the editor and idling (or select-clicking) never uploads.
  assert.equal(simulate([[], [], []]), 0);
  // One real edit uploads once; idles after it re-run the gate for free.
  const one = [rect(1)];
  assert.equal(simulate([one, one, [...one], [rect(1)]]), 1);
});

test('only a state that differs from the last save uploads', () => {
  const a = [rect(1)];
  const b = [rect(1), rect(2, 80)];
  // save a → edit to b (upload) → undo to a (upload: differs from b) →
  // redo to b (upload) → b again (skip).
  assert.equal(simulate([a, b, a, b, b]), 4);
  // Edit then undo before the idle save fires: the saved state is reached
  // again, so nothing is sent.
  assert.equal(uploadNeeded([], annosHash([])), null);
});

test('a real change is detected (geometry, text and order)', () => {
  const base = annosHash([rect(1)]);
  assert.notEqual(uploadNeeded([rect(1, 41)], base), null);
  assert.notEqual(uploadNeeded([{ ...rect(1), text: 'hi' }], base), null);
  assert.notEqual(uploadNeeded([rect(2), rect(1)], annosHash([rect(1), rect(2)])), null);
});

test('flatten cleans up pending entry on synchronous worker postMessage error and zeros canvas', async () => {
  const createdCanvases: Array<{ width: number; height: number }> = [];
  let bitmapClosed = false;
  const g = globalThis as Record<string, unknown>;
  const origDoc = g.document;
  const origWorker = g.Worker;
  const origOffscreen = g.OffscreenCanvas;
  const origCreateBitmap = g.createImageBitmap;
  try {
    g.document = {
      createElement: () => {
        const c = {
          width: 0,
          height: 0,
          getContext: () => ({ setTransform() {}, clearRect() {}, drawImage() {}, save() {}, restore() {} }),
          toBlob: (cb: (b: Blob | null) => void) => cb(new Blob(['png'], { type: 'image/png' })),
        };
        createdCanvases.push(c);
        return c;
      },
    };
    g.OffscreenCanvas = class {};
    g.createImageBitmap = async () => ({
      close() { bitmapClosed = true; },
    });
    g.Worker = class {
      onmessage: unknown = null;
      onerror: unknown = null;
      postMessage() { throw new Error('DataCloneError'); }
      terminate() {}
    };

    const blob = await flatten({ width: 1200, height: 800 } as unknown as HTMLImageElement, []);
    assert.equal(blob.type, 'image/png');
    assert.equal(_pendingEncodeCount(), 0, 'pending worker entry must not leak on postMessage throw');
    assert.equal(bitmapClosed, true, 'bitmap must be closed when postMessage throws');
    assert.equal(createdCanvases.length, 1);
    assert.equal(createdCanvases[0].width, 0, 'export canvas width must be released');
    assert.equal(createdCanvases[0].height, 0, 'export canvas height must be released');
  } finally {
    g.document = origDoc;
    g.Worker = origWorker;
    g.OffscreenCanvas = origOffscreen;
    g.createImageBitmap = origCreateBitmap;
  }
});

test('non-resizable tools (text, badge, pen, highlight) expose no resize handles while shapes do', async () => {
  const { hitHandle, isResizable } = await import('../src/modules/snip/annotations.ts');
  const base = { x1: 10, y1: 10, x2: 110, y2: 60, color: '#e5484d', stroke: 3, font: 16 };
  assert.equal(isResizable({ id: 1, tool: 'rect', ...base }), true);
  assert.equal(hitHandle({ id: 1, tool: 'rect', ...base }, 6, 6), 0);

  for (const tool of ['text', 'badge', 'pen', 'highlight'] as const) {
    const a: Anno = {
      id: 2,
      tool,
      ...base,
      ...(tool === 'pen' || tool === 'highlight' ? { points: [{ x: 10, y: 10 }, { x: 110, y: 60 }] } : {}),
    };
    assert.equal(isResizable(a), false, `${tool} must not be resizable`);
    assert.equal(hitHandle(a, 6, 6), null, `${tool} must not hit resize handle`);
  }
});

test('wrapTextLines wraps long lines within maxW to match textarea editing', async () => {
  const { wrapTextLines } = await import('../src/modules/snip/annotations.ts');
  const fakeCtx = { measureText: (s: string) => ({ width: s.length * 10 }) } as unknown as CanvasRenderingContext2D;
  assert.deepEqual(wrapTextLines(fakeCtx, 'hello world from otto', 110), ['hello world', 'from otto']);
  assert.deepEqual(wrapTextLines(fakeCtx, 'a\nb', 110), ['a', 'b']);
});

test('committed text fits the wrapped lines inside the image and restores the canvas', async () => {
  const { fitTextInImage } = await import('../src/modules/snip/annotations.ts');
  const calls: string[] = [];
  const ctx = {
    save: () => calls.push('save'),
    setTransform: (...values: number[]) => calls.push(values.join(',')),
    measureText: (s: string) => ({ width: s.length * 10 }),
    restore: () => calls.push('restore'),
  } as unknown as CanvasRenderingContext2D;
  const result = fitTextInImage(ctx, { width: 118, height: 80 }, {
    id: 4, tool: 'text', text: 'hello world from otto', maxW: 300,
    x1: 113, x2: 113, y1: 72, y2: 72, font: 16, stroke: 3, color: 'red',
  });
  assert.deepEqual([result.maxW, result.x1, result.x2, result.y1, result.y2], [110, 4, 4, 36, 36]);
  assert.deepEqual(calls, ['save', '1,0,0,1,0,0', 'restore']);
});
