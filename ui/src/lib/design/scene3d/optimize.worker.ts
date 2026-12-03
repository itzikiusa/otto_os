// Module Web Worker for GLB optimization so gltf-transform + meshoptimizer WASM
// never blocks the WebView UI thread.
import { runOptimizeGlb } from './optimizeCore';

interface OptimizeWorkerRequest {
  id: number;
  buffer: ArrayBuffer;
  budget: number;
}

self.onmessage = async (event: MessageEvent<OptimizeWorkerRequest>) => {
  const { id, buffer, budget } = event.data;
  try {
    const result = await runOptimizeGlb(buffer, budget, (stage) => {
      self.postMessage({ id, type: 'progress', stage });
    });
    const outBuffer = result.bytes.buffer;
    self.postMessage(
      {
        id,
        type: 'done',
        result: {
          ...result,
          bytes: undefined,
          buffer: outBuffer,
          byteOffset: result.bytes.byteOffset,
          byteLength: result.bytes.byteLength,
        },
      },
      { transfer: [outBuffer] },
    );
  } catch (err) {
    self.postMessage({
      id,
      type: 'error',
      error: err instanceof Error ? err.message : String(err),
    });
  }
};
