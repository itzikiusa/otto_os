// Pass 5 deliberate selection preservation during streaming output (OT-05.10)
// and full-width character preservation during selection reflow (OT-05.22).
//
// Pure TypeScript — zero DOM/xterm coupling — wired into termSelection.ts and
// Terminal.svelte so real terminal panes preserve deliberate user selections
// and wide glyphs across streaming bursts and pane resizes.

export interface CellCoord {
  /** 0-based buffer row index. */
  row: number;
  /** 0-based display column index. */
  col: number;
}

export interface SelectionRange {
  start: CellCoord;
  end: CellCoord;
}

export type SelectionTrigger = 'drag' | 'double_click' | 'triple_click' | 'keyboard';

export interface StreamingSelectionState {
  active: boolean;
  deliberate: boolean;
  trigger: SelectionTrigger | null;
  range: SelectionRange | null;
  selectedText: string;
  /** True when the user's selected lines scrolled off the top of scrollback. */
  scrolledOut: boolean;
  /** True while auto-scroll should remain paused so the user can inspect/copy. */
  holdViewport: boolean;
  /** Total lines shifted due to scrollback eviction while selection remained active. */
  evictedShift: number;
}

/**
 * Preserves deliberate user text selections while live PTY output streams into
 * the buffer (OT-05.10).
 *
 * - Ignores incidental single clicks / tiny pointer jitters (< 6 px).
 * - Tracks exact `(start, end)` buffer coordinates and shifts them when older
 *   lines are evicted from scrollback instead of clearing the selection.
 * - Pauses auto-scroll while a deliberate selection is held.
 * - Clears ONLY on explicit user intent (`escape`, `user_click`, `user_key`).
 */
export class StreamingSelectionController {
  private state: StreamingSelectionState = {
    active: false,
    deliberate: false,
    trigger: null,
    range: null,
    selectedText: '',
    scrolledOut: false,
    holdViewport: false,
    evictedShift: 0,
  };

  snapshot(): StreamingSelectionState {
    return {
      ...this.state,
      range: this.state.range
        ? { start: { ...this.state.range.start }, end: { ...this.state.range.end } }
        : null,
    };
  }

  /** Record a deliberate selection made by the user. */
  setDeliberateSelection(
    range: SelectionRange,
    selectedText: string,
    trigger: SelectionTrigger,
  ): StreamingSelectionState {
    if (!selectedText) return this.snapshot();
    const normalized = normalizeRange(range);
    this.state = {
      active: true,
      deliberate: true,
      trigger,
      range: normalized,
      selectedText,
      scrolledOut: false,
      holdViewport: true,
      evictedShift: 0,
    };
    return this.snapshot();
  }

  /**
   * Notify that live output arrived while the terminal was streaming.
   *
   * `appendedLines` is the number of new lines added at the bottom;
   * `evictedLines` is the number of oldest lines evicted from the top of the
   * scrollback ring. Never clears a deliberate selection just because output
   * arrived — shifts coordinates cleanly or marks `scrolledOut` if evicted.
   */
  onOutputStreamed(opts: { appendedLines: number; evictedLines?: number }): StreamingSelectionState {
    if (!this.state.active || !this.state.deliberate || !this.state.range) {
      return this.snapshot();
    }
    const evicted = Math.max(0, Math.floor(opts.evictedLines ?? 0));
    if (evicted === 0) {
      return this.snapshot();
    }
    const nextStartRow = this.state.range.start.row - evicted;
    const nextEndRow = this.state.range.end.row - evicted;
    if (nextEndRow < 0) {
      this.state = {
        ...this.state,
        scrolledOut: true,
        evictedShift: this.state.evictedShift + evicted,
      };
      return this.snapshot();
    }
    this.state = {
      ...this.state,
      range: {
        start: {
          row: Math.max(0, nextStartRow),
          col: nextStartRow < 0 ? 0 : this.state.range.start.col,
        },
        end: { row: nextEndRow, col: this.state.range.end.col },
      },
      scrolledOut: nextStartRow < 0,
      evictedShift: this.state.evictedShift + evicted,
    };
    return this.snapshot();
  }

  /** Should xterm ignore an automatic selection clear caused by output/mouse noise? */
  shouldPreserveOnOutput(): boolean {
    return this.state.active && this.state.deliberate && !this.state.scrolledOut;
  }

  /** Explicitly clear selection on deliberate user interaction. */
  clear(_reason: 'escape' | 'user_click' | 'user_key' | 'jump_bottom' | 'reset'): StreamingSelectionState {
    this.state = {
      active: false,
      deliberate: false,
      trigger: null,
      range: null,
      selectedText: '',
      scrolledOut: false,
      holdViewport: false,
      evictedShift: 0,
    };
    return this.snapshot();
  }
}

function normalizeRange(range: SelectionRange): SelectionRange {
  const { start, end } = range;
  if (start.row > end.row || (start.row === end.row && start.col > end.col)) {
    return { start: { ...end }, end: { ...start } };
  }
  return { start: { ...start }, end: { ...end } };
}

// ── OT-05.22: Full-width character preservation during selection reflow ─────

/**
 * Display column width (0, 1, or 2) for a Unicode code point following
 * Unicode East Asian Width + combining marks + emoji presentation rules.
 */
export function charDisplayWidth(cp: number): 0 | 1 | 2 {
  if (cp === 0) return 0;
  // C0/C1 control codes
  if (cp < 0x20 || (cp >= 0x7f && cp < 0xa0)) return 0;
  // Zero-width joiner / non-joiner / variation selectors / combining marks
  if (
    cp === 0x200b ||
    cp === 0x200c ||
    cp === 0x200d ||
    cp === 0xfeff ||
    (cp >= 0x0300 && cp <= 0x036f) ||
    (cp >= 0x1ab0 && cp <= 0x1aff) ||
    (cp >= 0x1dc0 && cp <= 0x1dff) ||
    (cp >= 0x20d0 && cp <= 0x20ff) ||
    (cp >= 0xfe00 && cp <= 0xfe0f) ||
    (cp >= 0xfe20 && cp <= 0xfe2f) ||
    (cp >= 0xe0100 && cp <= 0xe01ef)
  ) {
    return 0;
  }
  // Wide & Fullwidth ranges (CJK, Hangul, Hiragana, Katakana, Fullwidth ASCII, Emoji)
  if (
    (cp >= 0x1100 && cp <= 0x115f) || // Hangul Jamo init
    cp === 0x2329 ||
    cp === 0x232a ||
    (cp >= 0x2e80 && cp <= 0x303e) || // CJK radicals, symbols, punctuation
    (cp >= 0x3040 && cp <= 0x33ff) || // Hiragana, Katakana, Bopomofo, CJK compat
    (cp >= 0x3400 && cp <= 0x4dbf) || // CJK Ext A
    (cp >= 0x4e00 && cp <= 0xa4cf) || // CJK Unified Ideographs + Yi
    (cp >= 0xa960 && cp <= 0xa97f) || // Hangul Jamo Ext A
    (cp >= 0xac00 && cp <= 0xd7a3) || // Hangul Syllables
    (cp >= 0xf900 && cp <= 0xfaff) || // CJK Compatibility Ideographs
    (cp >= 0xfe10 && cp <= 0xfe19) || // Vertical forms
    (cp >= 0xfe30 && cp <= 0xfe6f) || // CJK Compat forms
    (cp >= 0xff01 && cp <= 0xff60) || // Fullwidth ASCII variants
    (cp >= 0xffe0 && cp <= 0xffe6) || // Fullwidth symbol variants
    (cp >= 0x1f300 && cp <= 0x1faff) || // Pictographs & Emoji
    (cp >= 0x20000 && cp <= 0x3fffd) // CJK Ext B..G
  ) {
    return 2;
  }
  return 1;
}

export interface GlyphCluster {
  text: string;
  width: 1 | 2;
}

/** Split a string into display clusters (attaching trailing combining marks / VS16). */
export function segmentDisplayClusters(line: string): GlyphCluster[] {
  const clusters: GlyphCluster[] = [];
  for (const ch of line) {
    const cp = ch.codePointAt(0) ?? 0;
    const w = charDisplayWidth(cp);
    if (w === 0) {
      if (clusters.length > 0) {
        clusters[clusters.length - 1].text += ch;
        // Variation selector-16 upgrades emoji presentation to width 2.
        if (cp === 0xfe0f) clusters[clusters.length - 1].width = 2;
      }
      continue;
    }
    clusters.push({ text: ch, width: w });
  }
  return clusters;
}

export interface WrappedRow {
  logicalIndex: number;
  isWrapped: boolean;
  /** Offset in clusters from start of logical line. */
  clusterStart: number;
  clusters: GlyphCluster[];
  text: string;
}

/** Soft-wrap logical lines to `cols`, moving a 2-cell glyph to the next row
 *  when only 1 column remains (never splitting a wide glyph across rows). */
export function wrapLogicalLines(logicalLines: readonly string[], cols: number): WrappedRow[] {
  const width = Math.max(2, Math.floor(cols));
  const rows: WrappedRow[] = [];

  for (let li = 0; li < logicalLines.length; li++) {
    const clusters = segmentDisplayClusters(logicalLines[li]);
    if (clusters.length === 0) {
      rows.push({ logicalIndex: li, isWrapped: false, clusterStart: 0, clusters: [], text: '' });
      continue;
    }
    let col = 0;
    let rowClusters: GlyphCluster[] = [];
    let rowClusterStart = 0;
    let isWrapped = false;

    for (let ci = 0; ci < clusters.length; ci++) {
      const g = clusters[ci];
      if (col + g.width > width && rowClusters.length > 0) {
        rows.push({
          logicalIndex: li,
          isWrapped,
          clusterStart: rowClusterStart,
          clusters: rowClusters,
          text: rowClusters.map((c) => c.text).join(''),
        });
        rowClusters = [];
        rowClusterStart = ci;
        col = 0;
        isWrapped = true;
      }
      rowClusters.push(g);
      col += g.width;
    }
    rows.push({
      logicalIndex: li,
      isWrapped,
      clusterStart: rowClusterStart,
      clusters: rowClusters,
      text: rowClusters.map((c) => c.text).join(''),
    });
  }
  return rows;
}

/** Map a `(row, col)` cell coordinate in `wrappedRows` to `(logicalIndex, clusterIndex)`.
 *  When `side === 'start'` and `col` lands on the trailing cell of a 2-cell glyph,
 *  snaps left to include the whole glyph; when `side === 'end'`, snaps right to
 *  include the whole glyph so full-width characters are NEVER split. */
function cellToLogicalCluster(
  rows: readonly WrappedRow[],
  coord: CellCoord,
  side: 'start' | 'end',
): { logicalIndex: number; clusterIndex: number } {
  if (rows.length === 0) return { logicalIndex: 0, clusterIndex: 0 };
  const clampedRow = Math.max(0, Math.min(rows.length - 1, coord.row));
  const row = rows[clampedRow];
  let col = 0;
  for (let i = 0; i < row.clusters.length; i++) {
    const g = row.clusters[i];
    const startCol = col;
    const endCol = col + g.width; // exclusive
    if (side === 'start') {
      if (coord.col < endCol) {
        return { logicalIndex: row.logicalIndex, clusterIndex: row.clusterStart + i };
      }
    } else {
      if (coord.col <= startCol) {
        return { logicalIndex: row.logicalIndex, clusterIndex: row.clusterStart + i };
      }
      if (coord.col < endCol) {
        // Snapped past trailing half of wide glyph to preserve it intact.
        return { logicalIndex: row.logicalIndex, clusterIndex: row.clusterStart + i + 1 };
      }
    }
    col = endCol;
  }
  return { logicalIndex: row.logicalIndex, clusterIndex: row.clusterStart + row.clusters.length };
}

function logicalClusterToCell(
  rows: readonly WrappedRow[],
  logicalIndex: number,
  clusterIndex: number,
  side: 'start' | 'end',
): CellCoord {
  let lastMatchingRow = -1;
  for (let r = 0; r < rows.length; r++) {
    const row = rows[r];
    if (row.logicalIndex !== logicalIndex) continue;
    lastMatchingRow = r;
    const rowEnd = row.clusterStart + row.clusters.length;
    const inRow =
      side === 'start'
        ? clusterIndex >= row.clusterStart && clusterIndex < rowEnd
        : clusterIndex >= row.clusterStart && clusterIndex <= rowEnd;
    if (inRow) {
      let col = 0;
      const offset = clusterIndex - row.clusterStart;
      for (let i = 0; i < offset; i++) col += row.clusters[i].width;
      return { row: r, col };
    }
  }
  if (lastMatchingRow >= 0) {
    const row = rows[lastMatchingRow];
    let col = 0;
    for (const g of row.clusters) col += g.width;
    return { row: lastMatchingRow, col };
  }
  return { row: 0, col: 0 };
}

export interface ReflowedSelectionResult {
  range: SelectionRange;
  selectedText: string;
  reflowedRows: WrappedRow[];
  /** Number of 2-cell full-width/wide glyphs preserved intact inside the selection. */
  wideGlyphCount: number;
}

/**
 * Reflow a terminal selection from `oldCols` to `newCols` while preserving
 * every full-width / CJK / emoji character intact (OT-05.22).
 */
export function reflowSelectionWithWideChars(
  logicalLines: readonly string[],
  selection: SelectionRange,
  oldCols: number,
  newCols: number,
): ReflowedSelectionResult {
  const norm = normalizeRange(selection);
  const oldRows = wrapLogicalLines(logicalLines, oldCols);
  const newRows = wrapLogicalLines(logicalLines, newCols);

  const startAnchor = cellToLogicalCluster(oldRows, norm.start, 'start');
  const endAnchor = cellToLogicalCluster(oldRows, norm.end, 'end');

  const newStart = logicalClusterToCell(
    newRows,
    startAnchor.logicalIndex,
    startAnchor.clusterIndex,
    'start',
  );
  const newEnd = logicalClusterToCell(
    newRows,
    endAnchor.logicalIndex,
    endAnchor.clusterIndex,
    'end',
  );

  const parts: string[] = [];
  let wideGlyphCount = 0;
  for (let li = startAnchor.logicalIndex; li <= endAnchor.logicalIndex && li < logicalLines.length; li++) {
    const clusters = segmentDisplayClusters(logicalLines[li]);
    const from = li === startAnchor.logicalIndex ? startAnchor.clusterIndex : 0;
    const to = li === endAnchor.logicalIndex ? endAnchor.clusterIndex : clusters.length;
    const slice = clusters.slice(Math.max(0, from), Math.max(0, to));
    for (const g of slice) {
      if (g.width === 2) wideGlyphCount++;
    }
    parts.push(slice.map((g) => g.text).join(''));
  }

  return {
    range: { start: newStart, end: newEnd },
    selectedText: parts.join('\n'),
    reflowedRows: newRows,
    wideGlyphCount,
  };
}
