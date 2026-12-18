/** Pure windowing helper for large notebooks (>30 cells).
 *  Computes spacer heights and visible indices while keeping focused/running cells pinned. */
export interface NotebookWindowSlice {
  windowed: boolean;
  startIdx: number;
  endIdx: number;
  topPadPx: number;
  bottomPadPx: number;
  mountedIndices: number[];
}

export const NB_WINDOW_THRESHOLD = 30;
export const NB_DEFAULT_CELL_HEIGHT = 180;
export const NB_OVERSCAN_CELLS = 4;

export function computeNotebookWindow(
  cellIds: readonly string[],
  heights: ReadonlyMap<string, number>,
  scrollTop: number,
  viewportHeight: number,
  pinnedIds: readonly (string | null | undefined)[],
): NotebookWindowSlice {
  const n = cellIds.length;
  if (n <= NB_WINDOW_THRESHOLD) {
    const mountedIndices: number[] = [];
    for (let i = 0; i < n; i++) mountedIndices.push(i);
    return {
      windowed: false,
      startIdx: 0,
      endIdx: n,
      topPadPx: 0,
      bottomPadPx: 0,
      mountedIndices,
    };
  }

  const vp = Math.max(240, viewportHeight);
  const tops = new Array<number>(n);
  let y = 0;
  for (let i = 0; i < n; i++) {
    tops[i] = y;
    y += heights.get(cellIds[i]) ?? NB_DEFAULT_CELL_HEIGHT;
  }
  const totalHeight = y;

  let startIdx = 0;
  while (startIdx < n) {
    const h = heights.get(cellIds[startIdx]) ?? NB_DEFAULT_CELL_HEIGHT;
    if (tops[startIdx] + h >= scrollTop) break;
    startIdx++;
  }
  startIdx = Math.max(0, startIdx - NB_OVERSCAN_CELLS);

  const bottomEdge = scrollTop + vp;
  let endIdx = startIdx;
  while (endIdx < n && tops[endIdx] < bottomEdge) endIdx++;
  endIdx = Math.min(n, endIdx + NB_OVERSCAN_CELLS);

  const pinSet = new Set<number>();
  if (pinnedIds.length > 0) {
    const indexById = new Map<string, number>();
    for (let i = 0; i < cellIds.length; i++) indexById.set(cellIds[i], i);
    for (const pid of pinnedIds) {
      if (!pid) continue;
      const idx = indexById.get(pid);
      if (idx !== undefined) pinSet.add(idx);
    }
  }

  // Pinned cells outside the window are rendered, so the spacers leave out their height.
  const mountedSet = new Set<number>();
  let pinnedAbove = 0;
  let pinnedBelow = 0;
  for (const idx of pinSet) {
    const h = heights.get(cellIds[idx]) ?? NB_DEFAULT_CELL_HEIGHT;
    if (idx < startIdx) { mountedSet.add(idx); pinnedAbove += h; }
    else if (idx >= endIdx) { mountedSet.add(idx); pinnedBelow += h; }
  }
  for (let i = startIdx; i < endIdx; i++) mountedSet.add(i);

  const topPadPx = Math.max(0, (tops[startIdx] ?? 0) - pinnedAbove);
  const renderedBottom = endIdx < n ? tops[endIdx] : totalHeight;
  const bottomPadPx = Math.max(0, totalHeight - renderedBottom - pinnedBelow);

  return {
    windowed: true,
    startIdx,
    endIdx,
    topPadPx,
    bottomPadPx,
    mountedIndices: [...mountedSet].sort((a, b) => a - b),
  };
}

export function observeViewportHeight(node: HTMLElement, onHeight: (h: number) => void): { destroy: () => void } {
  if (typeof ResizeObserver === 'undefined') return { destroy: () => {} };
  const ro = new ResizeObserver((entries) => {
    const h = entries[0]?.contentRect.height;
    if (h && h > 0) onHeight(h);
  });
  ro.observe(node);
  return { destroy: () => ro.disconnect() };
}

export function observeCellHeight(
  node: HTMLElement,
  opts: { id: string; heights: Map<string, number>; onChange: () => void },
): { update: (next: { id: string; heights: Map<string, number>; onChange: () => void }) => void; destroy: () => void } {
  let cur = opts;
  if (typeof ResizeObserver === 'undefined') return { update: (n) => (cur = n), destroy: () => {} };
  const ro = new ResizeObserver((entries) => {
    const h = Math.round(entries[0]?.contentRect.height ?? 0);
    if (h > 0 && cur.heights.get(cur.id) !== h) {
      cur.heights.set(cur.id, h);
      cur.onChange();
    }
  });
  ro.observe(node);
  return {
    update(next) { cur = next; },
    destroy: () => ro.disconnect(),
  };
}
