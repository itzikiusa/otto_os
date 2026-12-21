// 2-phase rAF batcher for multi-pane terminal resize/fit + font-size hysteresis.
//
// When 8+ agent terminals resize together (window resize, sidebar toggle, split
// drag), calling safeFit() independently in each pane interleaves DOM reads
// (clientWidth / clientHeight) with DOM writes (fontSize / resize / style.width),
// triggering N× synchronous layouts (measured at 225 layouts in Chromium CDP).
// Batching all reads before all writes inside one requestAnimationFrame keeps
// layout count bounded regardless of pane count.

import { ResizeCoalescer, type ResizeGrid } from './termRuntimeGuards.ts';

export { ResizeCoalescer, type ResizeGrid };

/** Create a per-pane resize coalescer bound to desktop settle cadence (OT-05.26). */
export function createPaneResizeCoalescer(
  onApply: (grid: ResizeGrid) => void,
  windowMs = 60,
): ResizeCoalescer {
  return new ResizeCoalescer({ windowMs, onApply });
}

export interface FitBatchEntry {
  /** Phase 1 (DOM read only): return true if this pane still needs a write pass. */
  read(): boolean;
  /** Phase 2 (DOM write + sendResize): runs only when `read()` returned true. */
  write(): void;
}

const pending = new Set<FitBatchEntry>();
let rafId: number | null = null;

function flushBatch(): void {
  rafId = null;
  if (pending.size === 0) return;
  const entries = [...pending];
  pending.clear();
  const dirty: FitBatchEntry[] = [];
  for (let i = 0; i < entries.length; i++) {
    try {
      if (entries[i].read()) dirty.push(entries[i]);
    } catch {
      /* detached pane */
    }
  }
  for (let i = 0; i < dirty.length; i++) {
    try {
      dirty[i].write();
    } catch {
      /* detached pane */
    }
  }
}

export function scheduleFitBatch(entry: FitBatchEntry): void {
  pending.add(entry);
  if (rafId === null) {
    rafId = requestAnimationFrame(flushBatch);
  }
}

export function cancelFitBatch(entry: FitBatchEntry): void {
  pending.delete(entry);
}

/**
 * Compute automatic desktop terminal font size with 1-step hysteresis so
 * subpixel WebKit cell-width rounding near the 80-col boundary never
 * oscillates 12 px ↔ 13 px across consecutive fit passes.
 */
export function stabilizeAutoFontSize(opts: {
  curFont: number;
  proposedCols: number;
  minFitCols: number;
  userFontSize: number;
  effFontSize: number;
  phone: boolean;
}): number {
  if (opts.phone) return opts.effFontSize;
  const zoomDelta = opts.userFontSize - 13;
  const rawAuto = Math.max(11, Math.min(13, Math.floor((opts.curFont * opts.proposedCols) / opts.minFitCols)));
  let target = Math.max(11, rawAuto + zoomDelta);
  // Stepping UP by 1 px right at the threshold can shrink proposedCols below
  // minFitCols on the next fit (causing a 12 ↔ 13 px oscillation in WebKit).
  // Require a 3-column margin before stepping back up.
  if (target > opts.curFont) {
    const safeAuto = Math.max(11, Math.min(13, Math.floor((opts.curFont * opts.proposedCols) / (opts.minFitCols + 3))));
    const safeTarget = Math.max(11, safeAuto + zoomDelta);
    if (safeTarget < target) target = opts.curFont;
  }
  return target;
}
