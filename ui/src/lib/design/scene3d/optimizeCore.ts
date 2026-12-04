// Shared gltf-transform + meshoptimizer pipeline (used inside optimize.worker.ts
// and as a fallback in optimize.ts when Web Workers are unavailable).
import { budgetStatus, WEB_BUDGET_BYTES } from './presets';

export interface OptimizeResult {
  bytes: Uint8Array<ArrayBuffer>;
  before: number;
  after: number;
  /** Human-readable steps actually applied. */
  steps: string[];
  compression: 'meshopt' | 'quantize';
  budget: ReturnType<typeof budgetStatus>;
}

export async function runOptimizeGlb(
  input: ArrayBuffer | Uint8Array,
  budget = WEB_BUDGET_BYTES,
  onProgress?: (stage: string) => void,
): Promise<OptimizeResult> {
  onProgress?.('Loading optimizer…');
  const [core, ext, fn, mo] = await Promise.all([
    import('@gltf-transform/core'),
    import('@gltf-transform/extensions'),
    import('@gltf-transform/functions'),
    import('meshoptimizer'),
  ]);
  const src = input instanceof Uint8Array ? input : new Uint8Array(input);
  const io = new core.WebIO().registerExtensions(ext.ALL_EXTENSIONS);
  let encoderReady = false;
  try {
    await Promise.all([mo.MeshoptEncoder.ready, mo.MeshoptDecoder.ready]);
    io.registerDependencies({ 'meshopt.encoder': mo.MeshoptEncoder, 'meshopt.decoder': mo.MeshoptDecoder });
    encoderReady = true;
  } catch {
    /* WASM unavailable — quantize only */
  }
  onProgress?.('Parsing GLB…');
  const doc = await io.readBinary(src);
  const steps = ['Deduplicated', 'Pruned unused data', 'Welded vertices'];
  onProgress?.('Deduplicating and welding vertices…');
  await doc.transform(fn.dedup(), fn.prune(), fn.weld());
  let compression: OptimizeResult['compression'] = 'quantize';
  if (encoderReady) {
    try {
      onProgress?.('Applying meshopt compression…');
      await doc.transform(fn.meshopt({ encoder: mo.MeshoptEncoder, level: 'medium' }));
      compression = 'meshopt';
      steps.push('Meshopt compression (quantized)');
    } catch {
      /* fall through to quantize */
    }
  }
  if (compression === 'quantize') {
    onProgress?.('Quantizing vertex data…');
    await doc.transform(fn.quantize());
    steps.push('Quantized vertex data');
  }
  onProgress?.('Writing optimized GLB…');
  const out = await io.writeBinary(doc);
  return {
    bytes: out,
    before: src.byteLength,
    after: out.byteLength,
    steps,
    compression,
    budget: budgetStatus(out.byteLength, budget),
  };
}
