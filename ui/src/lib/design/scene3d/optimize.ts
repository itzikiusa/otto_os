// "Optimize for web" — shrink a GLB for site embeds with gltf-transform (MIT)
// + meshoptimizer (MIT) in a dedicated Web Worker with zero-copy ArrayBuffer
// transfer, progress callbacks, and cancellation.
import { WEB_BUDGET_BYTES } from './presets';
import { runOptimizeGlb, type OptimizeResult } from './optimizeCore';

export type { OptimizeResult };

export interface OptimizeOptions {
  signal?: AbortSignal;
  onProgress?: (stage: string) => void;
}

interface WorkerMsg {
  id: number;
  type: 'progress' | 'done' | 'error';
  stage?: string;
  error?: string;
  result?: Omit<OptimizeResult, 'bytes'> & { buffer: ArrayBuffer; byteOffset: number; byteLength: number };
}

let nextReqId = 1;

export async function optimizeGlb(
  input: ArrayBuffer | Uint8Array,
  budget = WEB_BUDGET_BYTES,
  opts: OptimizeOptions = {},
): Promise<OptimizeResult> {
  if (opts.signal?.aborted) {
    throw new DOMException('Optimization canceled', 'AbortError');
  }
  if (typeof Worker === 'undefined') {
    return runOptimizeGlb(input, budget, opts.onProgress);
  }

  const buffer =
    input instanceof ArrayBuffer
      ? input
      : input.byteOffset === 0 && input.byteLength === input.buffer.byteLength
        ? (input.buffer as ArrayBuffer)
        : (input.slice().buffer as ArrayBuffer);

  const id = nextReqId++;
  const worker = new Worker(new URL('./optimize.worker.ts', import.meta.url), { type: 'module' });

  return new Promise<OptimizeResult>((resolve, reject) => {
    let settled = false;
    const cleanup = () => {
      opts.signal?.removeEventListener('abort', onAbort);
      worker.terminate();
    };
    const onAbort = () => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(new DOMException('Optimization canceled', 'AbortError'));
    };
    opts.signal?.addEventListener('abort', onAbort, { once: true });

    worker.onmessage = (event: MessageEvent<WorkerMsg>) => {
      const msg = event.data;
      if (!msg || msg.id !== id) return;
      if (msg.type === 'progress') {
        if (msg.stage) opts.onProgress?.(msg.stage);
        return;
      }
      if (settled) return;
      settled = true;
      cleanup();
      if (msg.type === 'error') {
        reject(new Error(msg.error || 'Optimization failed'));
        return;
      }
      const r = msg.result!;
      const bytes = new Uint8Array(r.buffer, r.byteOffset, r.byteLength);
      resolve({
        bytes,
        before: r.before,
        after: r.after,
        steps: r.steps,
        compression: r.compression,
        budget: r.budget,
      });
    };

    worker.onerror = (err) => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(new Error(err.message || 'Optimization worker failed'));
    };

    opts.onProgress?.('Starting optimizer worker…');
    worker.postMessage({ id, buffer, budget }, [buffer]);
  });
}
