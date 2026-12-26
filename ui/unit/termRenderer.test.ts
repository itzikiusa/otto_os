import { test } from 'node:test';
import assert from 'node:assert/strict';
import { disposeWebgl, softwareRendering, gpuSlots } from '../src/lib/components/termRenderer.ts';

function root(name: string | null): HTMLElement {
  return { querySelector: () => ({ getContext: () => ({
    getExtension: () => name && { UNMASKED_RENDERER_WEBGL: 1 },
    getParameter: () => name,
  }) }) } as unknown as HTMLElement;
}

test('hardware accelerated and private canvases retain the ordinary eight-slot budget', () => {
  assert.equal(gpuSlots(undefined, 6), 8);
  assert.equal(gpuSlots(false, 6), 8);
  assert.equal(softwareRendering(root('Apple GPU')), false);
  assert.equal(softwareRendering(root(null)), false);
  assert.equal(softwareRendering(undefined), false);
  assert.equal(softwareRendering({ querySelector: () => { throw Error('restricted'); } } as unknown as HTMLElement), false);
});

test('software WebGL falls back only when multiple terminals share the page', () => {
  assert.equal(softwareRendering(root('ANGLE (Vulkan, SwiftShader Device)')), true);
  assert.equal(softwareRendering(root('llvmpipe (LLVM)')), true);
  assert.equal(gpuSlots(true, 1), 8);
  assert.equal(gpuSlots(true, 2), 0);
  assert.equal(gpuSlots(true, 6), 0);
});

test('disposing a WebGL addon stops its blink timer and gives the context back', () => {
  const calls: string[] = [];
  const _renderer = {
    _cursorBlinkStateManager: { dispose: () => calls.push('blink') },
    _gl: { getExtension: (name: string) => ({ loseContext: () => calls.push(name) }) },
  };
  disposeWebgl({ dispose: () => { calls.push('addon'); throw Error('already disposed'); }, _renderer } as never);
  assert.deepEqual(calls, ['blink', 'addon', 'WEBGL_lose_context']);
  assert.doesNotThrow(() => disposeWebgl({ dispose() {} }));
});
