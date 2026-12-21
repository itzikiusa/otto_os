// Pure text-edit helpers for applying and previewing a language server's edits
// (1-based lines, UTF-16 columns, as `IdeTextEdit` carries them).

import { plural, pluralNoun } from '../../../lib/plural.ts';
import type { IdeTextEdit } from '../store/ideTypes';

export type DiffLineKind = 'context' | 'remove' | 'add';

export interface DiffPreviewLine {
  kind: DiffLineKind;
  /** 1-based line number in the before file (set for `remove` and `context`). */
  oldLine?: number;
  /** 1-based line number in the after file (set for `add` and `context`). */
  newLine?: number;
  text: string;
}

export interface DiffPreviewRegion {
  /** 1-based starting line in the before file. */
  oldStart: number;
  oldCount: number;
  /** 1-based starting line in the after file. */
  newStart: number;
  newCount: number;
  /** 1-based first and last changed line numbers for compact headers. */
  startLine: number;
  endLine: number;
  /** Count of removed + added lines in this region (excluding unchanged context). */
  changedCount: number;
  lines: DiffPreviewLine[];
  /** Number of diff lines hidden inside this region in compact preview mode. */
  truncatedLines?: number;
}

export interface FileDiffPreview {
  /** All distinct changed regions in ascending line order. */
  regions: DiffPreviewRegion[];
  /** Compact subset of regions shown initially before expanding to full diff. */
  previewRegions: DiffPreviewRegion[];
  /** Count of changed regions omitted from `previewRegions`. */
  hiddenRegionCount: number;
  /** Total diff lines hidden (both inside truncated regions and in omitted regions). */
  hiddenLineCount: number;
  /** True whenever `previewRegions` omits regions or lines and full diff can be expanded. */
  truncated: boolean;
}

export interface ExtractChangedRegionsOpts {
  /** Unchanged context lines to include around each region (default `0`). */
  contextLines?: number;
  /** Max regions shown in compact preview before "Show full diff" (default `4`). */
  maxPreviewRegions?: number;
  /** Max diff lines shown in compact preview before "Show full diff" (default `16`). */
  maxPreviewLines?: number;
}

function lineStartsOf(src: string): number[] {
  const starts = [0];
  for (let i = 0; i < src.length; i++) if (src.charCodeAt(i) === 10) starts.push(i + 1);
  return starts;
}

export function textEditToOffsets(src: string, edit: IdeTextEdit): { from: number; to: number } {
  const starts = lineStartsOf(src);
  const toOff = (ln: number, col: number): number => {
    if (Math.floor(ln) > starts.length) return src.length; // past EOF: append (no trailing newline case)
    const idx = Math.max(0, Math.floor(ln) - 1);
    const lineStart = starts[idx];
    const limit = idx + 1 < starts.length ? starts[idx + 1] - 1 : src.length;
    return Math.min(limit, Math.max(lineStart, lineStart + Math.max(0, Math.floor(col) - 1)));
  };
  const from = toOff(edit.start_line, edit.start_col);
  const to = Math.max(from, toOff(edit.end_line, edit.end_col));
  return { from, to };
}

/** Edits at one position apply in their given order (gopls inserts a new file's lines as several edits at 0:0). */
export function applyTextEditsToString(src: string, edits: IdeTextEdit[]): string {
  const resolved = edits
    .map((e, i) => ({ ...textEditToOffsets(src, e), newText: e.new_text, i }))
    .sort((a, b) => b.from - a.from || b.to - a.to || b.i - a.i);
  let out = src;
  for (let i = 0; i < resolved.length; i++) {
    const r = resolved[i];
    out = out.slice(0, r.from) + r.newText + out.slice(r.to);
  }
  return out;
}

type RawDiffOp =
  | { kind: 'equal'; oldLine: number; newLine: number; text: string }
  | { kind: 'remove'; oldLine: number; text: string }
  | { kind: 'add'; newLine: number; text: string };

function trimTrailingNewlineSplit(text: string): string[] {
  if (text === '') return [];
  return text.endsWith('\n') ? text.slice(0, -1).split('\n') : text.split('\n');
}

function splitForDiff(before: string, after: string): { b: string[]; a: string[] } {
  if (before === after) return { b: [], a: [] };
  const b = trimTrailingNewlineSplit(before);
  const a = trimTrailingNewlineSplit(after);
  if (b.length === a.length && b.every((line, idx) => line === a[idx])) {
    return { b: before.split('\n'), a: after.split('\n') };
  }
  return { b, a };
}

const MAX_POS_CHECKS_PER_LINE = 256;
const MAX_MYERS_D = 800;

/**
 * Find the longest contiguous equal run in `b[bStart..bEnd)` vs `a[aStart..aEnd)`,
 * breaking ties by lower frequency, smaller diagonal drift, and proximity to the
 * midpoint so repeated separators split evenly in O(log N) instead of linearly.
 */
function findBestEqualRun(
  b: readonly string[],
  bStart: number,
  bEnd: number,
  a: readonly string[],
  aStart: number,
  aEnd: number,
): { bi: number; aj: number; len: number } | null {
  const bLen = bEnd - bStart;
  const aLen = aEnd - aStart;
  const aPositions = new Map<string, number[]>();
  for (let j = aStart; j < aEnd; j++) {
    const line = a[j];
    const list = aPositions.get(line);
    if (list) list.push(j);
    else aPositions.set(line, [j]);
  }

  const bCenter = bStart + bLen / 2;
  const aCenter = aStart + aLen / 2;
  let bestBi = -1;
  let bestAj = -1;
  let bestLen = 0;
  let bestFreq = Infinity;
  let bestDrift = Infinity;
  let bestCenterDist = Infinity;

  const evaluate = (bi: number, aj: number, freq: number): void => {
    if (bi > bStart && aj > aStart && b[bi - 1] === a[aj - 1]) return;
    let len = 1;
    while (bi + len < bEnd && aj + len < aEnd && b[bi + len] === a[aj + len]) len++;
    const drift = Math.abs((bi - bStart) - (aj - aStart));
    const centerDist = Math.abs(bi + len / 2 - bCenter) + Math.abs(aj + len / 2 - aCenter);
    const isBetter =
      len > bestLen
      || (len === bestLen && (
        freq < bestFreq
        || (freq === bestFreq && (
          drift < bestDrift
          || (drift === bestDrift && (
            centerDist < bestCenterDist
            || (centerDist === bestCenterDist && bi < bestBi)
          ))
        ))
      ));
    if (isBetter) {
      bestBi = bi;
      bestAj = aj;
      bestLen = len;
      bestFreq = freq;
      bestDrift = drift;
      bestCenterDist = centerDist;
    }
  };

  for (let bi = bStart; bi < bEnd; bi++) {
    const posList = aPositions.get(b[bi]);
    if (!posList) continue;
    const freq = posList.length;
    if (freq <= MAX_POS_CHECKS_PER_LINE) {
      for (let pi = 0; pi < freq; pi++) evaluate(bi, posList[pi], freq);
      continue;
    }
    // High-frequency line: always probe near the proportional diagonal plus evenly spaced samples.
    const targetAj = aStart + Math.round(((bi - bStart) * aLen) / Math.max(1, bLen));
    let lo = 0;
    let hi = freq - 1;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (posList[mid] < targetAj) lo = mid + 1;
      else hi = mid;
    }
    const winStart = Math.max(0, lo - 16);
    const winEnd = Math.min(freq, lo + 17);
    for (let pi = winStart; pi < winEnd; pi++) evaluate(bi, posList[pi], freq);
    const step = Math.ceil(freq / MAX_POS_CHECKS_PER_LINE);
    for (let pi = 0; pi < freq; pi += step) {
      if (pi < winStart || pi >= winEnd) evaluate(bi, posList[pi], freq);
    }
  }
  return bestLen > 0 ? { bi: bestBi, aj: bestAj, len: bestLen } : null;
}

/** Myers O((N+M)D) shortest-edit-script line diff; returns `null` when exceeding `MAX_MYERS_D`. */
function tryMyersDiff(
  b: readonly string[],
  bStart: number,
  bEnd: number,
  a: readonly string[],
  aStart: number,
  aEnd: number,
  bOffset: number,
  aOffset: number,
): RawDiffOp[] | null {
  const n = bEnd - bStart;
  const m = aEnd - aStart;
  if (n === 0) {
    const out: RawDiffOp[] = [];
    for (let j = 0; j < m; j++) out.push({ kind: 'add', newLine: aOffset + aStart + j + 1, text: a[aStart + j] });
    return out;
  }
  if (m === 0) {
    const out: RawDiffOp[] = [];
    for (let i = 0; i < n; i++) out.push({ kind: 'remove', oldLine: bOffset + bStart + i + 1, text: b[bStart + i] });
    return out;
  }

  const max = Math.min(n + m, MAX_MYERS_D);
  const offset = max;
  const v = new Int32Array(2 * max + 1);
  const trace: Int32Array[] = [];

  for (let d = 0; d <= max; d++) {
    trace.push(v.slice(offset - d, offset + d + 1));
    for (let k = -d; k <= d; k += 2) {
      let x: number;
      if (k === -d || (k !== d && v[offset + k - 1] < v[offset + k + 1])) {
        x = v[offset + k + 1];
      } else {
        x = v[offset + k - 1] + 1;
      }
      let y = x - k;
      while (x < n && y < m && b[bStart + x] === a[aStart + y]) {
        x++;
        y++;
      }
      v[offset + k] = x;
      if (x >= n && y >= m) {
        const rev: RawDiffOp[] = [];
        let cx = n;
        let cy = m;
        for (let step = d; step > 0; step--) {
          const prevV = trace[step];
          const prevAt = (diag: number) => prevV[diag + step];
          const ck = cx - cy;
          const prevK = ck === -step || (ck !== step && prevAt(ck - 1) < prevAt(ck + 1)) ? ck + 1 : ck - 1;
          const prevX = prevAt(prevK);
          const prevY = prevX - prevK;
          while (cx > prevX && cy > prevY) {
            rev.push({ kind: 'equal', oldLine: bOffset + bStart + cx, newLine: aOffset + aStart + cy, text: b[bStart + cx - 1] });
            cx--;
            cy--;
          }
          if (cx === prevX) {
            rev.push({ kind: 'add', newLine: aOffset + aStart + cy, text: a[aStart + cy - 1] });
            cy--;
          } else {
            rev.push({ kind: 'remove', oldLine: bOffset + bStart + cx, text: b[bStart + cx - 1] });
            cx--;
          }
        }
        while (cx > 0 && cy > 0) {
          rev.push({ kind: 'equal', oldLine: bOffset + bStart + cx, newLine: aOffset + aStart + cy, text: b[bStart + cx - 1] });
          cx--;
          cy--;
        }
        rev.reverse();
        return rev;
      }
    }
  }
  return null;
}

type DiffWorkItem =
  | { kind: 'seg'; bStart: number; bEnd: number; aStart: number; aEnd: number }
  | { kind: 'equal_run'; bIdx: number; aIdx: number; len: number };

/**
 * Iterative anchor + center-balanced equal-run fallback when a diff exceeds Myers' step cap.
 * Never drops unchanged equal lines due to recursion depth limits.
 */
function anchorDiffIterative(
  b: readonly string[],
  a: readonly string[],
  bOffset: number,
  aOffset: number,
): RawDiffOp[] {
  const out: RawDiffOp[] = [];
  const stack: DiffWorkItem[] = [{ kind: 'seg', bStart: 0, bEnd: b.length, aStart: 0, aEnd: a.length }];

  while (stack.length > 0) {
    const task = stack.pop()!;
    if (task.kind === 'equal_run') {
      for (let k = 0; k < task.len; k++) {
        out.push({
          kind: 'equal',
          oldLine: bOffset + task.bIdx + k + 1,
          newLine: aOffset + task.aIdx + k + 1,
          text: b[task.bIdx + k],
        });
      }
      continue;
    }

    let { bStart, bEnd, aStart, aEnd } = task;
    while (bStart < bEnd && aStart < aEnd && b[bStart] === a[aStart]) {
      out.push({ kind: 'equal', oldLine: bOffset + bStart + 1, newLine: aOffset + aStart + 1, text: b[bStart] });
      bStart++;
      aStart++;
    }
    let tail = 0;
    while (
      tail < bEnd - bStart
      && tail < aEnd - aStart
      && b[bEnd - 1 - tail] === a[aEnd - 1 - tail]
    ) {
      tail++;
    }
    if (tail > 0) {
      stack.push({ kind: 'equal_run', bIdx: bEnd - tail, aIdx: aEnd - tail, len: tail });
      bEnd -= tail;
      aEnd -= tail;
    }

    if (bStart >= bEnd) {
      for (let j = aStart; j < aEnd; j++) out.push({ kind: 'add', newLine: aOffset + j + 1, text: a[j] });
      continue;
    }
    if (aStart >= aEnd) {
      for (let i = bStart; i < bEnd; i++) out.push({ kind: 'remove', oldLine: bOffset + i + 1, text: b[i] });
      continue;
    }

    if ((bEnd - bStart) + (aEnd - aStart) <= MAX_MYERS_D) {
      const myers = tryMyersDiff(b, bStart, bEnd, a, aStart, aEnd, bOffset, aOffset);
      if (myers) {
        for (let i = 0; i < myers.length; i++) out.push(myers[i]);
        continue;
      }
    }

    // 1. Unique anchors via LIS on `aj`.
    const bCounts = new Map<string, number>();
    const aCounts = new Map<string, number>();
    const aIndex = new Map<string, number>();
    for (let i = bStart; i < bEnd; i++) bCounts.set(b[i], (bCounts.get(b[i]) ?? 0) + 1);
    for (let j = aStart; j < aEnd; j++) {
      aCounts.set(a[j], (aCounts.get(a[j]) ?? 0) + 1);
      aIndex.set(a[j], j);
    }
    const pairs: Array<{ bi: number; aj: number }> = [];
    for (let i = bStart; i < bEnd; i++) {
      const line = b[i];
      if (bCounts.get(line) === 1 && aCounts.get(line) === 1) {
        pairs.push({ bi: i, aj: aIndex.get(line)! });
      }
    }
    if (pairs.length > 0) {
      const tails: number[] = [];
      const prev = new Int32Array(pairs.length).fill(-1);
      for (let i = 0; i < pairs.length; i++) {
        const target = pairs[i].aj;
        let lo = 0;
        let hi = tails.length;
        while (lo < hi) {
          const mid = (lo + hi) >> 1;
          if (pairs[tails[mid]].aj < target) lo = mid + 1;
          else hi = mid;
        }
        if (lo > 0) prev[i] = tails[lo - 1];
        tails[lo] = i;
      }
      const anchors: Array<{ bi: number; aj: number }> = [];
      for (let idx = tails.length ? tails[tails.length - 1] : -1; idx >= 0; idx = prev[idx]) {
        anchors.push(pairs[idx]);
      }
      anchors.reverse();

      const last = anchors[anchors.length - 1];
      if (last.bi + 1 < bEnd || last.aj + 1 < aEnd) {
        stack.push({ kind: 'seg', bStart: last.bi + 1, bEnd, aStart: last.aj + 1, aEnd });
      }
      for (let k = anchors.length - 1; k >= 0; k--) {
        const anc = anchors[k];
        stack.push({ kind: 'equal_run', bIdx: anc.bi, aIdx: anc.aj, len: 1 });
        const segBStart = k > 0 ? anchors[k - 1].bi + 1 : bStart;
        const segAStart = k > 0 ? anchors[k - 1].aj + 1 : aStart;
        if (segBStart < anc.bi || segAStart < anc.aj) {
          stack.push({ kind: 'seg', bStart: segBStart, bEnd: anc.bi, aStart: segAStart, aEnd: anc.aj });
        }
      }
      continue;
    }

    // 2. No unique anchors: split on the best center-balanced equal run iteratively.
    const run = findBestEqualRun(b, bStart, bEnd, a, aStart, aEnd);
    if (!run) {
      for (let i = bStart; i < bEnd; i++) out.push({ kind: 'remove', oldLine: bOffset + i + 1, text: b[i] });
      for (let j = aStart; j < aEnd; j++) out.push({ kind: 'add', newLine: aOffset + j + 1, text: a[j] });
      continue;
    }
    const bRight = run.bi + run.len;
    const aRight = run.aj + run.len;
    if (bRight < bEnd || aRight < aEnd) {
      stack.push({ kind: 'seg', bStart: bRight, bEnd, aStart: aRight, aEnd });
    }
    stack.push({ kind: 'equal_run', bIdx: run.bi, aIdx: run.aj, len: run.len });
    if (bStart < run.bi || aStart < run.aj) {
      stack.push({ kind: 'seg', bStart, bEnd: run.bi, aStart, aEnd: run.aj });
    }
  }

  return out;
}

/** Myers O((N+M)D) shortest-edit-script line diff with bounded step budget and iterative anchor fallback. */
function diffMidLines(bMid: string[], aMid: string[], bOffset: number, aOffset: number): RawDiffOp[] {
  const myers = tryMyersDiff(bMid, 0, bMid.length, aMid, 0, aMid.length, bOffset, aOffset);
  return myers ?? anchorDiffIterative(bMid, aMid, bOffset, aOffset);
}

/**
 * Slide pure-add and pure-remove runs forward across matching trailing equal lines
 * (matching git's diff hunk-shifting heuristic so appending a block ending in `}`
 * keeps the preceding `}` unchanged instead of splitting around it).
 */
function shiftHunksDown(ops: RawDiffOp[]): RawDiffOp[] {
  const out = ops.slice();
  let changed = true;
  while (changed) {
    changed = false;
    let i = 0;
    while (i < out.length) {
      if (out[i].kind === 'equal') { i++; continue; }
      const start = i;
      const kind = out[i].kind;
      while (i < out.length && out[i].kind === kind) i++;
      // Only shift pure-add or pure-remove runs bordered by equal/boundary on both sides.
      const pureLeft = start === 0 || out[start - 1].kind === 'equal';
      if (pureLeft && i < out.length && out[i].kind === 'equal' && out[start].text === out[i].text) {
        const eq = out[i] as Extract<RawDiffOp, { kind: 'equal' }>;
        if (kind === 'add') {
          const first = out[start] as Extract<RawDiffOp, { kind: 'add' }>;
          out[start] = { kind: 'equal', oldLine: eq.oldLine, newLine: first.newLine, text: eq.text };
          out[i] = { kind: 'add', newLine: eq.newLine, text: eq.text };
        } else {
          const first = out[start] as Extract<RawDiffOp, { kind: 'remove' }>;
          out[start] = { kind: 'equal', oldLine: first.oldLine, newLine: eq.newLine, text: eq.text };
          out[i] = { kind: 'remove', oldLine: eq.oldLine, text: eq.text };
        }
        changed = true;
      }
    }
  }
  return out;
}

function diffLines(before: string, after: string): RawDiffOp[] {
  const { b, a } = splitForDiff(before, after);
  if (b.length === 0 && a.length === 0) return [];
  let head = 0;
  while (head < b.length && head < a.length && b[head] === a[head]) head++;
  let tail = 0;
  while (tail < b.length - head && tail < a.length - head && b[b.length - 1 - tail] === a[a.length - 1 - tail]) tail++;

  const ops: RawDiffOp[] = [];
  for (let i = 0; i < head; i++) {
    ops.push({ kind: 'equal', oldLine: i + 1, newLine: i + 1, text: b[i] });
  }
  const mid = diffMidLines(b.slice(head, b.length - tail), a.slice(head, a.length - tail), head, head);
  for (let i = 0; i < mid.length; i++) ops.push(mid[i]);
  for (let t = 0; t < tail; t++) {
    const bi = b.length - tail + t;
    const ai = a.length - tail + t;
    ops.push({ kind: 'equal', oldLine: bi + 1, newLine: ai + 1, text: b[bi] });
  }
  return shiftHunksDown(ops);
}

/** Order consecutive changed ops with removals before insertions so replacements read cleanly. */
function normalizeChangeRun(ops: RawDiffOp[]): DiffPreviewLine[] {
  const out: DiffPreviewLine[] = [];
  let i = 0;
  while (i < ops.length) {
    if (ops[i].kind === 'equal') {
      const eq = ops[i] as Extract<RawDiffOp, { kind: 'equal' }>;
      out.push({ kind: 'context', oldLine: eq.oldLine, newLine: eq.newLine, text: eq.text });
      i++;
      continue;
    }
    const removes: DiffPreviewLine[] = [];
    const adds: DiffPreviewLine[] = [];
    while (i < ops.length && ops[i].kind !== 'equal') {
      const op = ops[i];
      if (op.kind === 'remove') removes.push({ kind: 'remove', oldLine: op.oldLine, text: op.text });
      else if (op.kind === 'add') adds.push({ kind: 'add', newLine: op.newLine, text: op.text });
      i++;
    }
    out.push(...removes, ...adds);
  }
  return out;
}

/**
 * Extract every distinct changed region between `before` and `after` without ever marking
 * unchanged context lines as removals or insertions. Builds both the full `regions` list
 * and a fair compact `previewRegions` subset (always showing at least the first 2 changed
 * regions when >= 2 exist) with exact hidden counts so the UI can offer "Show full diff".
 */
export function extractChangedRegions(
  before: string,
  after: string,
  opts: ExtractChangedRegionsOpts = {},
): FileDiffPreview {
  const contextLines = Math.max(0, Math.floor(opts.contextLines ?? 0));
  const maxPreviewRegions = Math.max(2, Math.floor(opts.maxPreviewRegions ?? 4));
  const maxPreviewLines = Math.max(4, Math.floor(opts.maxPreviewLines ?? 16));

  const ops = diffLines(before, after);
  if (ops.length === 0) {
    return { regions: [], previewRegions: [], hiddenRegionCount: 0, hiddenLineCount: 0, truncated: false };
  }

  // Locate maximal spans of changed ops.
  const changeSpans: Array<{ start: number; end: number }> = [];
  let i = 0;
  while (i < ops.length) {
    if (ops[i].kind === 'equal') { i++; continue; }
    const start = i;
    while (i < ops.length && ops[i].kind !== 'equal') i++;
    changeSpans.push({ start, end: i });
  }
  if (changeSpans.length === 0) {
    return { regions: [], previewRegions: [], hiddenRegionCount: 0, hiddenLineCount: 0, truncated: false };
  }

  // Merge spans only when `contextLines > 0` and their context windows overlap.
  const groups: Array<{ start: number; end: number }> = [];
  for (let s = 0; s < changeSpans.length; s++) {
    const winStart = Math.max(0, changeSpans[s].start - contextLines);
    const winEnd = Math.min(ops.length, changeSpans[s].end + contextLines);
    const prev = groups[groups.length - 1];
    if (prev && contextLines > 0 && winStart <= prev.end) {
      prev.end = winEnd;
    } else {
      groups.push({ start: winStart, end: winEnd });
    }
  }

  const regions: DiffPreviewRegion[] = groups.map((g) => {
    const slice = ops.slice(g.start, g.end);
    const lines = normalizeChangeRun(slice);
    let oldStart = 0;
    let oldCount = 0;
    let newStart = 0;
    let newCount = 0;
    let startLine = 0;
    let endLine = 0;
    let changedCount = 0;
    for (let k = 0; k < lines.length; k++) {
      const ln = lines[k];
      if (ln.kind === 'context' || ln.kind === 'remove') {
        if (!oldStart && ln.oldLine) oldStart = ln.oldLine;
        oldCount++;
      }
      if (ln.kind === 'context' || ln.kind === 'add') {
        if (!newStart && ln.newLine) newStart = ln.newLine;
        newCount++;
      }
      if (ln.kind !== 'context') {
        changedCount++;
        const num = ln.newLine ?? ln.oldLine ?? 1;
        if (!startLine || num < startLine) startLine = num;
        if (num > endLine) endLine = num;
      }
    }
    if (!oldStart) oldStart = newStart || 1;
    if (!newStart) newStart = oldStart || 1;
    if (!startLine) startLine = newStart;
    if (!endLine) endLine = startLine;
    return { oldStart, oldCount, newStart, newCount, startLine, endLine, changedCount, lines };
  });

  const totalLines = regions.reduce((sum, r) => sum + r.lines.length, 0);
  if (regions.length <= maxPreviewRegions && totalLines <= maxPreviewLines) {
    return { regions, previewRegions: regions, hiddenRegionCount: 0, hiddenLineCount: 0, truncated: false };
  }

  // Always show at least the first 2 distinct changed regions when >= 2 exist,
  // capping oversized regions fairly so later regions remain visible up front.
  const minVisible = Math.min(2, regions.length);
  const firstMinLines = regions.slice(0, minVisible).reduce((sum, r) => sum + r.lines.length, 0);
  const previewRegions: DiffPreviewRegion[] = [];
  let shownLines = 0;

  if (firstMinLines > maxPreviewLines) {
    const baseCap = Math.max(2, Math.floor(maxPreviewLines / minVisible));
    const budgets = regions.slice(0, minVisible).map((r) => Math.min(r.lines.length, baseCap));
    let remaining = Math.max(0, maxPreviewLines - budgets.reduce((s, b) => s + b, 0));
    for (let idx = 0; idx < minVisible && remaining > 0; idx++) {
      const need = regions[idx].lines.length - budgets[idx];
      if (need > 0) {
        const give = Math.min(need, remaining);
        budgets[idx] += give;
        remaining -= give;
      }
    }
    for (let idx = 0; idx < minVisible; idx++) {
      const r = regions[idx];
      const take = budgets[idx];
      const hiddenHere = r.lines.length - take;
      previewRegions.push(hiddenHere > 0 ? { ...r, lines: r.lines.slice(0, take), truncatedLines: hiddenHere } : r);
      shownLines += take;
    }
  } else {
    const capRegions = Math.min(regions.length, maxPreviewRegions);
    for (let idx = 0; idx < capRegions; idx++) {
      const r = regions[idx];
      if (idx < minVisible || shownLines + r.lines.length <= maxPreviewLines) {
        previewRegions.push(r);
        shownLines += r.lines.length;
      } else {
        break;
      }
    }
  }

  const hiddenRegionCount = regions.length - previewRegions.length;
  const hiddenLineCount = Math.max(0, totalLines - shownLines);
  return {
    regions,
    previewRegions,
    hiddenRegionCount,
    hiddenLineCount,
    truncated: hiddenRegionCount > 0 || hiddenLineCount > 0,
  };
}

/**
 * Compact per-line before/after pairs across all changed regions (at most `max`),
 * omitting unchanged context lines between distant edits.
 */
export function changedLines(before: string, after: string, max = 25): Array<{ line: number; before: string; after: string }> {
  const diff = extractChangedRegions(before, after, { contextLines: 0 });
  const out: Array<{ line: number; before: string; after: string }> = [];
  for (let r = 0; r < diff.regions.length && out.length < max; r++) {
    const region = diff.regions[r];
    const removes = region.lines.filter((l) => l.kind === 'remove');
    const adds = region.lines.filter((l) => l.kind === 'add');
    const count = Math.max(removes.length, adds.length);
    for (let idx = 0; idx < count && out.length < max; idx++) {
      const rem = removes[idx];
      const add = adds[idx];
      out.push({
        line: add?.newLine ?? rem?.oldLine ?? region.startLine + idx,
        before: rem?.text ?? '',
        after: add?.text ?? '',
      });
    }
  }
  return out;
}

/**
 * The preview's line on the files an edit writes straight to disk (none is open in a tab, so
 * ⌘Z in the editor cannot undo it): which, which are new, which are renamed, and whether Local
 * History keeps the version each replaces.
 */
export function diskWriteNote(written: string[], created: string[], history: boolean, renamed: string[] = []): string | undefined {
  const names = (paths: string[]): string => paths.map((p) => p.slice(p.lastIndexOf('/') + 1)).join(', ');
  const parts: string[] = [];
  if (written.length) parts.push(`Written to disk: ${names(written)}${history ? ' (Local History keeps the previous version)' : ''}`);
  if (created.length) parts.push(`Created: ${names(created)}`);
  if (renamed.length) parts.push(`Renamed: ${names(renamed)}`);
  return parts.length ? `${parts.join('. ')}. ⌘Z undoes only the open tabs.` : undefined;
}

/**
 * Compact summary note for a unified multi-file refactor undo plan.
 * Highlights preserved external edits when conflicts are detected.
 */
export function refactorUndoSummaryNote(counts: {
  cleanReverts: number;
  createdRemoves: number;
  conflicts: number;
  alreadyReverted: number;
}): string {
  const parts: string[] = [];
  if (counts.cleanReverts > 0) parts.push(`${plural(counts.cleanReverts, 'clean revert')}`);
  if (counts.createdRemoves > 0) parts.push(`${plural(counts.createdRemoves, 'created file')} to remove`);
  if (counts.conflicts > 0) {
    parts.push(`${plural(counts.conflicts, 'conflict')} (later external ${pluralNoun(counts.conflicts, 'edit')} preserved by default)`);
  }
  if (counts.alreadyReverted > 0) parts.push(`${counts.alreadyReverted} already reverted`);
  return parts.join(' · ');
}
