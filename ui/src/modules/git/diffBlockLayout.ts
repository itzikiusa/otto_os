// Block-level row/height prefix index + zero-retention search helper for DiffViewer.
// Keeps row rebuilds and layout measurement O(files + changed_file_rows) instead
// of flattening and Fenwick-rebuilding 100k+ rows across every file on every frame.
import type { FileDiff } from '../../lib/api/types';
import { estimateRow, isOverlayRow, type Row } from '../../lib/diff/diff-model';

export interface FileBlock {
  path: string;
  deps: unknown[];
  rows: Row[];
  mob: boolean;
  heights: Float64Array;
  totalHeight: number;
  /** Lazily built local prefix sums of `heights` (length rows.length + 1). */
  rowOffsets: Float64Array | null;
  /** Local indices in `rows` that are overlay rows (comment/composer/fcomments). */
  overlayLocal: number[];
}

export interface BlockLayout {
  blocks: readonly FileBlock[];
  blockRowOffsets: Int32Array;
  blockHeightOffsets: Float64Array;
  blockIndexByPath: ReadonlyMap<string, number>;
  n: number;
  total: number;
  rowAtIdx: (i: number) => Row | undefined;
  heightAt: (i: number) => number;
  offsetAt: (i: number) => number;
  rowAt: (y: number) => number;
  addHeight: (i: number, delta: number) => void;
  findRowKey: (key: string, hintIdx?: number) => number;
  findLineRow: (path: string, line?: number | null, side?: 'old' | 'new' | null) => number;
  collectOverlays: () => { r: Row; i: number; top: number }[];
  sliceRange: (start: number, end: number) => { r: Row; i: number }[];
  findNextHunk: (cur: number, delta: 1 | -1) => number;
  findNextUnresolvedComment: (cur: number) => number;
}

export function buildFileBlock(
  path: string,
  deps: unknown[],
  rows: Row[],
  mob: boolean,
  measured: ReadonlyMap<string, number>,
): FileBlock {
  const heights = new Float64Array(rows.length);
  const overlayLocal: number[] = [];
  let totalHeight = 0;
  for (let j = 0; j < rows.length; j++) {
    const r = rows[j];
    const h = measured.get(r.key) ?? estimateRow(r, mob);
    heights[j] = h;
    totalHeight += h;
    if (isOverlayRow(r)) {
      overlayLocal.push(j);
    }
  }
  return { path, deps, rows, mob, heights, totalHeight, rowOffsets: null, overlayLocal };
}

function ensureLocalOffsets(b: FileBlock): Float64Array {
  if (b.rowOffsets) return b.rowOffsets;
  const h = b.heights;
  const off = new Float64Array(h.length + 1);
  let acc = 0;
  for (let i = 0; i < h.length; i++) {
    acc += h[i];
    off[i + 1] = acc;
  }
  b.rowOffsets = off;
  return off;
}

function searchIntPrefix(offsets: Int32Array, count: number, idx: number): number {
  let lo = 0;
  let hi = count - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (offsets[mid + 1] <= idx) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function searchFloatPrefix(offsets: Float64Array, count: number, y: number): number {
  let lo = 0;
  let hi = count - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (offsets[mid + 1] <= y) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

export function buildBlockLayout(blocks: readonly FileBlock[]): BlockLayout {
  const bLen = blocks.length;
  const blockRowOffsets = new Int32Array(bLen + 1);
  const blockHeightOffsets = new Float64Array(bLen + 1);
  const blockIndexByPath = new Map<string, number>();
  let totalRows = 0;
  let totalH = 0;
  for (let b = 0; b < bLen; b++) {
    const blk = blocks[b];
    blockIndexByPath.set(blk.path, b);
    totalRows += blk.rows.length;
    totalH += blk.totalHeight;
    blockRowOffsets[b + 1] = totalRows;
    blockHeightOffsets[b + 1] = totalH;
  }

  const rowAtIdx = (i: number): Row | undefined => {
    if (i < 0 || i >= totalRows || bLen === 0) return undefined;
    const b = searchIntPrefix(blockRowOffsets, bLen, i);
    return blocks[b].rows[i - blockRowOffsets[b]];
  };

  const heightAt = (i: number): number => {
    if (i < 0 || i >= totalRows || bLen === 0) return 0;
    const b = searchIntPrefix(blockRowOffsets, bLen, i);
    return blocks[b].heights[i - blockRowOffsets[b]] ?? 0;
  };

  const offsetAt = (i: number): number => {
    if (i <= 0 || bLen === 0) return 0;
    if (i >= totalRows) return blockHeightOffsets[bLen];
    const b = searchIntPrefix(blockRowOffsets, bLen, i);
    const local = i - blockRowOffsets[b];
    if (local === 0) return blockHeightOffsets[b];
    return blockHeightOffsets[b] + ensureLocalOffsets(blocks[b])[local];
  };

  const rowAt = (y: number): number => {
    if (totalRows <= 0 || bLen === 0 || y <= 0) return 0;
    if (y >= blockHeightOffsets[bLen]) return totalRows - 1;
    const b = searchFloatPrefix(blockHeightOffsets, bLen, y);
    const blk = blocks[b];
    if (blk.rows.length <= 1) return blockRowOffsets[b];
    const off = ensureLocalOffsets(blk);
    const local = searchFloatPrefix(off, blk.rows.length, y - blockHeightOffsets[b]);
    return blockRowOffsets[b] + local;
  };

  const addHeight = (i: number, delta: number): void => {
    if (i < 0 || i >= totalRows || bLen === 0 || delta === 0) return;
    const b = searchIntPrefix(blockRowOffsets, bLen, i);
    const blk = blocks[b];
    const local = i - blockRowOffsets[b];
    blk.heights[local] += delta;
    blk.totalHeight += delta;
    blk.rowOffsets = null;
    for (let k = b + 1; k <= bLen; k++) blockHeightOffsets[k] += delta;
  };

  const findRowKey = (key: string, hintIdx = -1): number => {
    if (hintIdx >= 0 && hintIdx < totalRows && rowAtIdx(hintIdx)?.key === key) return hintIdx;
    for (let b = 0; b < bLen; b++) {
      const rs = blocks[b].rows;
      for (let j = 0; j < rs.length; j++) {
        if (rs[j].key === key) return blockRowOffsets[b] + j;
      }
    }
    return -1;
  };

  const findLineRow = (path: string, line?: number | null, side?: 'old' | 'new' | null): number => {
    const b = blockIndexByPath.get(path);
    if (b === undefined) return -1;
    const base = blockRowOffsets[b];
    if (line == null) return base;
    const rs = blocks[b].rows;
    let fallbackComment = -1;
    for (let j = 0; j < rs.length; j++) {
      const r = rs[j];
      if (r.kind === 'line') {
        const hit =
          side === 'old'
            ? r.line.old_line === line
            : side === 'new'
              ? r.line.new_line === line
              : r.line.new_line === line || r.line.old_line === line;
        if (hit) return base + j;
      } else if (r.kind === 'split') {
        const hit =
          side === 'old'
            ? r.sr.left?.old_line === line
            : side === 'new'
              ? r.sr.right?.new_line === line
              : r.sr.right?.new_line === line || r.sr.left?.old_line === line;
        if (hit) return base + j;
      } else if (fallbackComment < 0 && r.kind === 'comment') {
        if (r.comments.some((c) => c.line === line && (!side || !c.side || c.side === side))) {
          fallbackComment = base + j;
        }
      } else if (fallbackComment < 0 && r.kind === 'ai') {
        if (r.line === line && (!side || !r.side || r.side === side)) {
          fallbackComment = base + j;
        }
      }
    }
    return fallbackComment >= 0 ? fallbackComment : base;
  };

  const collectOverlays = (): { r: Row; i: number; top: number }[] => {
    const out: { r: Row; i: number; top: number }[] = [];
    for (let b = 0; b < bLen; b++) {
      const blk = blocks[b];
      if (blk.overlayLocal.length === 0) continue;
      const baseRow = blockRowOffsets[b];
      const baseY = blockHeightOffsets[b];
      const off = ensureLocalOffsets(blk);
      for (let k = 0; k < blk.overlayLocal.length; k++) {
        const local = blk.overlayLocal[k];
        out.push({ r: blk.rows[local], i: baseRow + local, top: baseY + off[local] });
      }
    }
    return out;
  };

  const sliceRange = (start: number, end: number): { r: Row; i: number }[] => {
    const s = Math.max(0, start);
    const e = Math.min(totalRows, end);
    if (s >= e || bLen === 0) return [];
    const out: { r: Row; i: number }[] = new Array(e - s);
    let outIdx = 0;
    let b = searchIntPrefix(blockRowOffsets, bLen, s);
    while (b < bLen && blockRowOffsets[b] < e) {
      const base = blockRowOffsets[b];
      const rs = blocks[b].rows;
      const from = Math.max(0, s - base);
      const to = Math.min(rs.length, e - base);
      for (let j = from; j < to; j++) out[outIdx++] = { r: rs[j], i: base + j };
      b++;
    }
    return out;
  };

  const findNextHunk = (cur: number, delta: 1 | -1): number => {
    if (totalRows === 0 || bLen === 0) return -1;
    if (delta > 0) {
      const start = Math.max(0, cur + 1);
      if (start >= totalRows) return -1;
      for (let b = searchIntPrefix(blockRowOffsets, bLen, start); b < bLen; b++) {
        const rs = blocks[b].rows;
        if (rs.length <= 1) continue;
        const from = Math.max(0, start - blockRowOffsets[b]);
        for (let j = from; j < rs.length; j++) if (rs[j].kind === 'hunk') return blockRowOffsets[b] + j;
      }
    } else {
      const start = Math.min(totalRows - 1, cur - 1);
      if (start < 0) return -1;
      for (let b = searchIntPrefix(blockRowOffsets, bLen, start); b >= 0; b--) {
        const rs = blocks[b].rows;
        if (rs.length <= 1) continue;
        const to = Math.min(rs.length - 1, start - blockRowOffsets[b]);
        for (let j = to; j >= 0; j--) if (rs[j].kind === 'hunk') return blockRowOffsets[b] + j;
      }
    }
    return -1;
  };

  const hasUnresolved = (r: Row): boolean =>
    (r.kind === 'comment' || r.kind === 'fcomments') && r.comments.some((c) => !c.resolved);

  const findNextUnresolvedComment = (cur: number): number => {
    if (totalRows === 0 || bLen === 0) return -1;
    for (let b = cur + 1 < totalRows ? searchIntPrefix(blockRowOffsets, bLen, Math.max(0, cur + 1)) : bLen; b < bLen; b++) {
      const blk = blocks[b];
      if (blk.overlayLocal.length === 0) continue;
      for (const local of blk.overlayLocal) {
        const gi = blockRowOffsets[b] + local;
        if (gi > cur && hasUnresolved(blk.rows[local])) return gi;
      }
    }
    const maxB = Math.min(bLen - 1, cur >= 0 ? searchIntPrefix(blockRowOffsets, bLen, Math.min(totalRows - 1, cur)) : -1);
    for (let b = 0; b <= maxB; b++) {
      const blk = blocks[b];
      if (blk.overlayLocal.length === 0) continue;
      for (const local of blk.overlayLocal) {
        const gi = blockRowOffsets[b] + local;
        if (gi <= cur && hasUnresolved(blk.rows[local])) return gi;
      }
    }
    return -1;
  };

  return {
    blocks,
    blockRowOffsets,
    blockHeightOffsets,
    blockIndexByPath,
    n: totalRows,
    get total() {
      return blockHeightOffsets[bLen];
    },
    rowAtIdx,
    heightAt,
    offsetAt,
    rowAt,
    addHeight,
    findRowKey,
    findLineRow,
    collectOverlays,
    sliceRange,
    findNextHunk,
    findNextUnresolvedComment,
  };
}

/** Case-insensitive search over path + changed lines without retaining
 *  concatenated lowercase hunk copies in a long-lived WeakMap. */
export function fileMatchesFast(f: FileDiff, qLower: string): boolean {
  if (f.path.toLowerCase().includes(qLower)) return true;
  if (f.old_path && f.old_path.toLowerCase().includes(qLower)) return true;
  for (let hi = 0; hi < f.hunks.length; hi++) {
    const lines = f.hunks[hi].lines;
    for (let li = 0; li < lines.length; li++) {
      const l = lines[li];
      if (l.origin !== 'context' && l.content.toLowerCase().includes(qLower)) return true;
    }
  }
  return false;
}

/** The hunk being read at row `idx` (the top of the view): the hunk it sits
 *  in, or — on a file header — the next hunk below. Keyboard staging (⌥S). */
export function hunkRowNear(l: Pick<BlockLayout, 'rowAtIdx' | 'findNextHunk'>, idx: number): Extract<Row, { kind: 'hunk' }> | null {
  let i = l.rowAtIdx(idx)?.kind === 'file' ? l.findNextHunk(idx, 1) : idx;
  for (let r = l.rowAtIdx(i); r && r.kind !== 'file'; r = l.rowAtIdx(--i)) if (r.kind === 'hunk') return r;
  return null;
}

/** Whether a mounted diff row must be observed by ResizeObserver.
 *  - Overlay rows (comments, composers, inline AI review cards) always vary in
 *    height (expand, edit, wrap) and must ALWAYS be measured, even in unwrapped
 *    desktop mode.
 *  - When any overlay exists in the diff layout, mounted code/header rows must
 *    also be observed so zoom levels or custom font scales never cause `.drow-overlay`
 *    absolute `top` offsets to drift away from the actual DOM rows. */
export function shouldObserveDiffRow(opts: {
  wrapLines: boolean;
  isMobile: boolean;
  isOverlay: boolean;
  hasOverlays: boolean;
}): boolean {
  return opts.isOverlay || opts.wrapLines || opts.isMobile || opts.hasOverlays;
}
