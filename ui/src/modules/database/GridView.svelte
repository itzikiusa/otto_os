<script lang="ts">
  import { rowMenu } from '../../lib/rowMenu';
  // Virtualized results table: sticky two-line header (name over type),
  // monospace cells, numbers right-aligned in tabular figures, NULL as a dim
  // italic `NULL`, objects/arrays as compact JSON with a separate expand-to-view cell
  // viewer. Columns auto-size to their content, are drag-resizable and
  // drag-reorderable, and an optional filter row sits under the header. Sort /
  // search / quick-filter state is owned by ResultsGrid and arrives as props;
  // the header + cell context menus are callbacks; every editing concern
  // (drafts, selection, viewer) lives on `flow`.
  //
  // Layout stability: nothing that resolves AFTER the rows paint (the
  // editability probe, the PK lookup) may change a column's width. The
  // row-number column reserves the selection-checkbox slot whether or not the
  // result turns out editable, so the grid never shifts sideways when the
  // probe lands (the "table jumps when I open it" bug).
  import { onDestroy, tick, untrack } from 'svelte';
  import type { Attachment } from 'svelte/attachments';
  import Icon from '../../lib/components/Icon.svelte';
  import type { QueryResult } from '../../lib/api/types';
  import type { EditFlow } from './EditFlow.svelte';
  import { gridValue } from '../../lib/database/blob-text';
  import { CELL_MAX, cellDisplay, cellStr, clip, copyWithToast, isComplex, previewJson } from './results-format';
  import { registerFindProvider } from '../../lib/findProviders';
  import { autoWidthCh, columnKind, columnZone, edgeAt, MIN_CH, moveColumn, pinFirst, rowNumberWidthCh, visibleOrder, withHidden, type ColumnKind } from './grid-format';
  import { buildCell, editorCell, hpadCell, sameSig, widthStyle } from './grid-cells';
  import { cellRange, describeActiveCell, navTarget, nextCell, paintFocus, paintRange, rangeStats, rangeTsv, type GridPos } from './grid-range';
  import { layoutOf, layoutState, readLayout, writeLayout } from './grid-layout';
  import { precisionRisk } from './grid-inspection';
  import { copyNumericText } from './spreadsheet-copy';
  import { catchPaste, clipboardBlock, forgetCopy, pasteNote, planPaste, rememberCopy, type PastePlan } from './grid-paste';
  import { registerSelectAll } from '../../lib/selectall';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { plural } from '../../lib/plural';

  interface Props {
    result: QueryResult;
    liveRows: unknown[][];
    /** Filtered + sorted rows, each carrying its ORIGINAL liveRows index. */
    viewRows: { row: unknown[]; idx: number }[];
    mini: boolean;
    expandJson: boolean;
    flow: EditFlow;
    filtering: boolean;
    searchLc: string;
    sortCol: number | null;
    sortDir: 'asc' | 'desc' | null;
    /** Secondary sort keys (Shift+click), shown as ▲2 / ▼3 on their headers. */
    sortThen?: { col: number; dir: 'asc' | 'desc' }[];
    /** Column-name signature of the result — widths, order + scroll reset when it changes. */
    resetToken: string;
    /** Show the per-column filter row under the header. */
    filterRow?: boolean;
    /** Per-column filter text, keyed by ORIGINAL column index. */
    colFilters?: Record<number, string>;
    oncolfilter?: (ci: number, text: string) => void;
    /** A filter box gained (column index) or lost (null) focus. */
    oncolfocus?: (ci: number | null) => void;
    /** The keyboard/click cursor moved onto a row (its liveRows index). */
    onfocusrow?: (idx: number | null) => void;
    /** The keyboard/click cursor moved onto a column (its original column index). */
    onfocuscol?: (ci: number | null) => void;
    /** C-210: footer stats of the selected range, null without one. */
    onrange?: (stats: string | null) => void;
    oncellmenu: (e: MouseEvent, ci: number, v: unknown, rowIdx: number) => void;
    onheadermenu: (
      e: MouseEvent,
      ci: number,
      layout?: {
        pinned: boolean;
        togglePin: () => void;
        autoFit: () => void;
        resetLayout: () => void;
        hasCustomLayout: boolean;
      },
    ) => void;
    oncyclesort: (ci: number, add?: boolean) => void;
    hidden?: string[]; // column names hidden in this tab (header menu → Hide column; hidden-cols.svelte.ts)
    layoutKey?: string | null; // a table view's key: order / pins / widths persist per table (grid-layout.ts)
  }
  let {
    result,
    liveRows,
    viewRows,
    mini,
    expandJson,
    flow,
    filtering,
    searchLc,
    sortCol,
    sortDir,
    sortThen = [],
    resetToken,
    filterRow = false,
    colFilters = {},
    oncolfilter,
    oncolfocus,
    onfocusrow,
    onfocuscol,
    onrange,
    oncellmenu,
    onheadermenu,
    oncyclesort,
    hidden = [],
    layoutKey = null,
  }: Props = $props();

  // ── Windowed virtualization (main grid only) ─────────────────────────────────
  // Render only the rows in (or near) the viewport, with spacer rows preserving
  // the full scroll height. Row height is fixed in CSS (see ROW_H), so the math
  // is exact and we can scroll smoothly through 100k+ rows.
  // "Expand JSON" mode pretty-prints complex cells inline; rows grow to a fixed
  // taller height so the virtualization math stays exact.
  const ROW_H = $derived(expandJson ? 168 : 26); // must match `.grid tbody td` height
  const OVERSCAN = 12;
  let scrollEl = $state<HTMLDivElement | null>(null);
  let scrollTop = $state(0);
  let viewportH = $state(0);
  const virtualize = $derived(!mini);
  // ── Column (horizontal) virtualisation ──────────────────────────────────────
  // A 200–300-column ClickHouse result used to mount every column of every
  // windowed row (10–20k cells, 12×N rebuilt per scroll step). Past HVIRT_MIN
  // columns the body renders only the columns near the viewport: a leading
  // spacer cell spanning (colspan) the columns before the window, the window's
  // real cells, a trailing spacer for the rest. The header and filter rows
  // are windowed the same way: a `<colgroup>` carries every column's width
  // and the table switches to `table-layout: fixed` with a definite width, so
  // the grid no longer depends on 300 header cells. Those header cells (a
  // button + four spans each) used to be re-laid out on EVERY vertical step —
  // measured in WebKit at 15 of the 33 ms a 300 px step cost on a 300-column
  // result, vs 5 ms with only the window's headers mounted. Column edges are
  // arithmetic (prefix sums of the widths in ch × a measured px-per-ch), never
  // a read of N header cells. Cells keep their real `data-p` (display
  // position), so delegated clicks, the keyboard cursor and find are
  // unaffected. RTL works the same way: the edges are measured from the
  // table's inline START, and RTL's scrollLeft runs 0 → negative, so the
  // window reads |scrollLeft|. Off for mini grids.
  const HVIRT_MIN = 40;
  /** Columns rendered beyond each side of the viewport. */
  const COL_OVERSCAN = 3;
  /** Window bounds snap to multiples of this, so a horizontal scroll rebuilds
   *  the mounted rows every few columns rather than on every column edge. */
  const COL_CHUNK = 4;
  let scrollLeft = $state(0);
  let viewportW = $state(0);
  let rtl = $state(false);
  /** Rendered px per `ch` of a column width and the row-number column's px
   *  width — measured once per width change (see the effect below); the
   *  defaults only place the very first window. */
  let pxPerCh = $state(7.2);
  let rnPx = $state(60);

  // Mobile flex heights can start at zero. Observe until layout settles and on resize.
  $effect(() => {
    const el = scrollEl;
    if (!el) return;
    viewportH = el.clientHeight;
    viewportW = el.clientWidth;
    rtl = getComputedStyle(el).direction === 'rtl';
    const ro = new ResizeObserver(() => {
      // Keep a visible cursor on shrink, but respect manual scrolling away from it.
      const row = el.clientHeight < viewportH && document.activeElement === el ? focusCell?.r : undefined;
      const keep = row !== undefined && row * ROW_H < el.scrollTop + viewportH - HEAD_H;
      viewportH = el.clientHeight;
      viewportW = el.clientWidth;
      if (keep && row * ROW_H >= el.scrollTop) ensureRowVisible(row);
    });
    ro.observe(el);
    return () => ro.disconnect();
  });

  // Preserve column widths / order / scroll when the new result has the SAME
  // columns (a re-run of the same query), so the grid doesn't jump; reset them
  // only when the shape actually changes — `resetToken` is that signature.
  // A table view restores the layout saved for its table.
  $effect(() => {
    void resetToken;
    const saved = layoutKey ? readLayout(layoutKey) : null;
    scrollTop = 0;
    if (scrollEl) scrollEl.scrollTop = 0;
    dragCol = null;
    ({ order, pinned: pinnedCols, widths: colWidths } = layoutState(saved, untrack(() => result.columns.map((c) => c.name))));
  });
  // …and saves it after a change (debounced: a drag-resize changes it per move).
  $effect(() => {
    const k = layoutKey;
    const names = result.columns.map((c) => c.name);
    const layout = layoutOf(names, order, pinnedCols, colWidths);
    if (!k || order.length !== names.length) return;
    const t = setTimeout(() => {
      if (untrack(hasCustomLayout) || readLayout(k)) writeLayout(k, layout);
    }, 300);
    return () => clearTimeout(t);
  });

  // ── Column order + pinned columns ──────────────────────────────────────────
  // Display position → ORIGINAL column index. Everything row-side (values,
  // edits, menus, filters) keeps speaking original indices. Pinned columns
  // lead `cols` so their sticky offsets stack cleanly from the row-number edge.
  let order = $state.raw<number[]>([]);
  let pinnedCols = $state.raw<number[]>([]);
  const baseCols = $derived(
    visibleOrder(order.length === result.columns.length ? order : result.columns.map((_c, i) => i), result.columns, hidden),
  );
  const cols = $derived(pinFirst(baseCols, pinnedCols));
  const pinOffsets = $derived.by(() => {
    const out = new Map<number, number>(); const pinnedSet = new Set(pinnedCols);
    let offset = 0;
    for (const ci of cols) {
      if (!pinnedSet.has(ci)) break;
      out.set(ci, offset);
      offset += widthsCh[ci] ?? MIN_CH;
    }
    return out;
  });
  const fkTargetByCol = $derived.by(() => {
    const map = new Map<string, string[]>();
    for (const fk of flow.editFks) {
      for (const colName of fk.columns) {
        const list = map.get(colName) ?? [];
        if (!list.includes(fk.ref_table)) list.push(fk.ref_table);
        map.set(colName, list);
      }
    }
    return map;
  });
  const thenMark = (ci: number) => { const i = sortThen.findIndex((k) => k.col === ci); return i < 0 ? '' : `${sortThen[i].dir === 'asc' ? '▲' : '▼'}${i + 2}`; };
  function togglePin(ci: number): void { pinnedCols = pinnedCols.includes(ci) ? pinnedCols.filter((x) => x !== ci) : [...pinnedCols, ci]; }
  function resetColumnLayout(): void {
    colWidths = {};
    pinnedCols = [];
    order = result.columns.map((_c, i) => i);
  }
  function hasCustomLayout(): boolean {
    if (pinnedCols.length > 0 || Object.keys(colWidths).length > 0) return true;
    return order.length === result.columns.length && order.some((ci, i) => ci !== i);
  }
  function openHeaderMenu(e: MouseEvent, ci: number): void {
    onheadermenu(e, ci, {
      pinned: pinnedCols.includes(ci),
      togglePin: () => togglePin(ci),
      autoFit: () => resetWidth(ci),
      resetLayout: resetColumnLayout,
      hasCustomLayout: hasCustomLayout(),
    });
  }
  let dragFrom = $state<number | null>(null);
  let dropAt = $state<number | null>(null);
  function onHeadDragStart(e: DragEvent, pos: number): void {
    dragFrom = pos;
    e.dataTransfer?.setData('text/plain', String(pos));
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
  }
  function onHeadDragOver(e: DragEvent, pos: number): void {
    if (dragFrom === null) return;
    e.preventDefault();
    dropAt = pos;
  }
  function onHeadDrop(e: DragEvent, pos: number): void {
    e.preventDefault();
    if (dragFrom !== null) order = withHidden(moveColumn(cols, dragFrom, pos), order.length === result.columns.length ? order : result.columns.map((_c, i) => i));
    onHeadDragEnd();
  }
  function onHeadDragEnd(): void { [dragFrom, dropAt] = [null, null]; }

  // Per-column layout kind (numbers right-aligned, JSON link-styled…); the zone a date-time column is shown in (temporal-zone.ts).
  const zoneOf = (c: { type_hint?: string | null }) => columnZone(flow.engine, c.type_hint, flow.sessionTz);
  const kinds = $derived.by<ColumnKind[]>(() => {
    const sampleN = Math.min(liveRows.length, 50);
    const colVals = new Array<unknown>(sampleN);
    return result.columns.map((c, i) => {
      for (let r = 0; r < sampleN; r++) colVals[r] = liveRows[r][i];
      return columnKind(c.type_hint, colVals);
    });
  });

  // Row-number column width: a function of the ROW COUNT only (see header note).
  const rnCh = $derived(rowNumberWidthCh(liveRows.length));

  // The visible window over viewRows, plus the spacer heights above/below it.
  const total = $derived(viewRows.length);
  const startIdx = $derived(
    virtualize ? Math.max(0, Math.floor(scrollTop / ROW_H) - OVERSCAN) : 0,
  );
  const endIdx = $derived(
    virtualize ? Math.min(total, Math.ceil((scrollTop + viewportH) / ROW_H) + OVERSCAN) : total,
  );
  const windowRows = $derived(virtualize ? viewRows.slice(startIdx, endIdx) : viewRows);
  const padTop = $derived(startIdx * ROW_H);
  const padBottom = $derived(Math.max(0, (total - endIdx) * ROW_H));

  // Patch the virtual window in the rendering phase, not in a scroll-event
  // microtask. WebKit can reset the native offset while committing that row /
  // spacer swap during scroll dispatch. One queued frame also coalesces bursts
  // without forcing a synchronous layout read after every DOM patch.
  let scrollFrame: number | undefined;
  function onScroll(): void {
    if (!scrollEl || scrollFrame !== undefined) return;
    scrollFrame = requestAnimationFrame(() => {
      scrollFrame = undefined;
      if (!scrollEl) return;
      scrollTop = scrollEl.scrollTop;
      if (hvirt) scrollLeft = scrollEl.scrollLeft;
    });
  }
  onDestroy(() => { if (scrollFrame !== undefined) cancelAnimationFrame(scrollFrame); });

  // Keep horizontal virtualization active even when columns are pinned (Codex #77):
  // pinned columns sit at display positions `0 .. pinCount - 1` and stay mounted,
  // while unpinned columns `pinCount .. cols.length - 1` remain windowed.
  const pinCount = $derived(pinOffsets.size);
  const hvirt = $derived(virtualize && result.columns.length > HVIRT_MIN);
  /** Horizontal scroll offset from the inline start (RTL scrolls negative). */
  const inlineScroll = $derived(Math.abs(scrollLeft));
  /** Right edge (px, from the table's start) of each display position:
   *  row-number width + prefix sum of the column widths. Pure arithmetic —
   *  recomputed when widths / order change, never per scroll step. */
  const colEdges = $derived.by<number[]>(() => {
    if (!hvirt) return [];
    const edges = new Array<number>(cols.length);
    let x = rnPx;
    for (let p = 0; p < cols.length; p++) {
      x += widthsCh[cols[p]] * pxPerCh;
      edges[p] = x;
    }
    return edges;
  });
  // Calibrate px-per-ch from the laid-out table (two layout reads, after the
  // DOM settles) whenever the widths or the font can change.
  $effect(() => {
    if (!hvirt) return;
    void widthsCh;
    void filterRow;
    const el = scrollEl;
    let live = true;
    void tick().then(() => {
      if (!live || !el) return;
      const table = el.querySelector<HTMLElement>('table');
      const rn = el.querySelector<HTMLElement>('thead th.rownum');
      if (!table || !rn) return;
      let sum = 0;
      for (const w of widthsCh) sum += w;
      const rnW = rn.offsetWidth;
      const per = sum > 0 ? (table.offsetWidth - rnW) / sum : 0;
      if (rnW > 0 && Math.abs(rnW - rnPx) >= 0.5) rnPx = rnW;
      if (per > 0 && Math.abs(per - pxPerCh) > 0.01) pxPerCh = per;
    });
    return () => {
      live = false;
    };
  });
  /** [colStart, colEnd) — the UNPINNED display positions the body renders
   *  (positions `0 .. pinCount - 1` are pinned and always mounted). */
  const colWindow = $derived.by<[number, number]>(() => {
    const n = cols.length;
    const pc = pinCount;
    if (!hvirt || colEdges.length !== n || n === 0) return [pc, n];
    const pinEdge = pc > 0 ? (colEdges[pc - 1] ?? rnPx) : rnPx;
    const visStart = Math.max(pinEdge, inlineScroll + (pinEdge - rnPx));
    const first = edgeAt(colEdges, visStart);
    const last = edgeAt(colEdges, inlineScroll + Math.max(viewportW, 1));
    const start = Math.max(pc, Math.floor((first - COL_OVERSCAN) / COL_CHUNK) * COL_CHUNK);
    const end = Math.min(n, Math.max(start, Math.ceil((last + 1 + COL_OVERSCAN) / COL_CHUNK) * COL_CHUNK));
    return [start, end];
  });
  const colStart = $derived(colWindow[0]);
  const colEnd = $derived(colWindow[1]);
  /** C-211: put the cursor on result column `ci` and scroll it into view. */
  export function revealColumn(ci: number): void {
    const c = cols.indexOf(ci);
    if (c < 0 || !scrollEl) return;
    [anchor, focusCell] = [null, { r: focusCell?.r ?? 0, c }];
    ensureColVisible(c);
    scrollEl.focus({ preventScroll: true });
    void tick().then(() => scrollEl?.querySelector('tbody td.kbd-focus')?.scrollIntoView({ block: 'nearest', inline: 'nearest' }));
  }
  /** Bring display column `pos` into the horizontal viewport (keyboard cursor). */
  function ensureColVisible(pos: number): void {
    if (!scrollEl || !hvirt) return;
    const right = colEdges[pos];
    if (right === undefined) return;
    const left = pos > 0 ? colEdges[pos - 1] : 0;
    const rn = (scrollEl.querySelector<HTMLElement>('thead th.rownum')?.offsetWidth ?? 0);
    const cur = Math.abs(scrollEl.scrollLeft);
    const sign = rtl ? -1 : 1;
    if (left - rn < cur) scrollEl.scrollLeft = sign * Math.max(0, left - rn);
    else if (right > cur + viewportW) scrollEl.scrollLeft = sign * (right - viewportW);
    scrollLeft = scrollEl.scrollLeft;
  }

  // ⌘F over every row (lib/findProviders.ts): the body mounts ~40 of 100k
  // rows, so find-in-page used to see ~0.05 % of a result. The provider
  // searches each row's DISPLAYED cell text (the same clip/preview the cells
  // render, NULL glyphs included) in column display order; the row-number
  // cell is `data-find-skip`. Mini grids mount every row — the DOM walk is
  // exact there, so the provider sits out.
  function findCellText(v: unknown): string {
    if (v === null || v === undefined) return 'NULL';
    return isComplex(v) ? clip(previewJson(v, CELL_MAX, expandJson)) : cellDisplay(v);
  }
  $effect(() =>
    registerFindProvider({
      root: () => scrollEl,
      active: () => virtualize,
      count: () => viewRows.length,
      text: (i) => {
        const r = viewRows[i];
        return r ? cols.map((ci) => findCellText(gridValue(result, ci, r.row[ci]))).join('\t') : '';
      },
      reveal: async (i) => {
        if (!scrollEl) return;
        scrollEl.scrollTop = Math.max(0, i * ROW_H - (viewportH - HEAD_H) / 2);
        scrollTop = scrollEl.scrollTop;
        await tick();
      },
      rowElement: (i) => {
        const r = viewRows[i];
        return r ? (scrollEl?.querySelector(`tbody td[data-r="${r.idx}"]`)?.parentElement ?? null) : null;
      },
    }),
  );

  // ── Column widths (auto widths: grid-format.ts `autoWidthCh`) ─────────────────
  /** Drag-overridden widths, keyed by column index (handles duplicate names cleanly). */
  let colWidths = $state.raw<Record<number, number>>({});

  const autoWidths = $derived.by<number[]>(() =>
    result ? result.columns.map((c, i) => autoWidthCh(c, liveRows, i, mini)) : [],
  );

  function widthFor(colIndex: number): number {
    return colWidths[colIndex] ?? autoWidths[colIndex] ?? MIN_CH;
  }
  /** Width (ch) per ORIGINAL column index, and the cell style per DISPLAY
   *  position — built once per width / order change, so a scroll step's new
   *  rows read an array instead of re-deriving 300 widths through the
   *  `colWidths` proxy each. */
  const widthsCh = $derived(result.columns.map((_c, ci) => widthFor(ci)));
  const widthStyles = $derived(cols.map((ci) => widthStyle(widthsCh[ci], pinOffsets.get(ci) ?? null)));
  /** The pinned display positions (`0 .. pinCount - 1`) always mounted, plus
   *  the windowed unpinned display positions (`colStart .. colEnd - 1`). */
  const pinnedHeadCols = $derived(cols.slice(0, pinCount));
  const headCols = $derived(hvirt ? cols.slice(colStart, colEnd) : cols.slice(pinCount));

  // Pointer-drag resize on a header's right edge.
  let dragCol = $state<number | null>(null);
  let dragStartX = 0;
  let dragStartCh = 0;
  const PX_PER_CH = 7.2; // approx for the monospace cell font at 12px

  function startResize(e: PointerEvent, colIndex: number): void {
    e.preventDefault();
    e.stopPropagation();
    dragCol = colIndex;
    dragStartX = e.clientX;
    dragStartCh = widthFor(colIndex);
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function onResizeMove(e: PointerEvent): void {
    if (dragCol === null) return;
    const deltaCh = (e.clientX - dragStartX) / PX_PER_CH;
    const next = Math.max(MIN_CH, Math.min(80, Math.round(dragStartCh + deltaCh)));
    colWidths = { ...colWidths, [dragCol]: next };
  }
  function endResize(e: PointerEvent): void {
    if (dragCol === null) return;
    try {
      (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
    } catch {
      /* capture may already be gone */
    }
    dragCol = null;
  }
  /** Double-click the resize handle → back to the auto width. */
  function resetWidth(colIndex: number): void {
    const next = { ...colWidths };
    delete next[colIndex];
    colWidths = next;
  }

  // Autofocus + select the inline editor input on open. Svelte actions can't be
  // async, so defer the focus/select to a microtask after mount.
  /** Type-to-edit seeds the editor with the key: keep the caret after it. */
  let caretAtEnd = false;
  function focusEditor(node: HTMLInputElement): void {
    const end = caretAtEnd;
    caretAtEnd = false;
    void tick().then(() => {
      node.focus();
      if (end) node.setSelectionRange(node.value.length, node.value.length);
      else node.select();
    });
  }
  /** Tab / Shift+Tab from an open editor: edit the next / previous editable
   *  cell in display order, wrapping to the next / previous row. */
  function editNextCell(rowIdx: number, ci: number, step: 1 | -1): void {
    const ok = (p: GridPos) => flow.isEditableCell(cols[p.c]) && !isComplex(viewRows[p.r].row[cols[p.c]]);
    const next = nextCell({ r: rowPos(rowIdx), c: cols.indexOf(ci) }, step, viewRows.length, cols.length, ok);
    if (!next) return;
    [anchor, focusCell] = [null, next];
    ensureRowVisible(next.r);
    ensureColVisible(next.c);
    flow.beginEdit(viewRows[next.r].idx, cols[next.c]);
  }

  // ── Keyboard grid navigation ─────────────────────────────────────────────────
  // Roving focus over the VISIBLE (filtered + sorted) rows: `r` indexes viewRows,
  // `c` the DISPLAY column. The scroll container owns focus + keydown; the
  // focused cell gets a ring. Arrows/Home/End/Page move, Enter edits (or expands
  // a complex / read-only cell), ⌘/Ctrl+C copies the cell, and ContextMenu /
  // Shift+F10 opens the row menu anchored to the cell.
  let focusCell = $state.raw<{ r: number; c: number } | null>(null);
  // Range selection: the far corner from the cursor (Shift+arrows / Shift+click / drag).
  let anchor = $state.raw<GridPos | null>(null);
  const range = $derived(cellRange(anchor, focusCell));
  $effect(() => {
    const g = range; // stats over at most 200k cells keep a drag responsive
    onrange?.(g && (g.r1 - g.r0 + 1) * (g.c1 - g.c0 + 1) <= 200_000 ? rangeStats(rangeCells(g)) : null);
  });
  const rangeCells = (g: NonNullable<typeof range>) => viewRows.slice(g.r0, g.r1 + 1).flatMap((v) => cols.slice(g.c0, g.c1 + 1).map((ci) => v.row[ci]));
  let rangeFrom: GridPos | null = null;

  // One click / dblclick / contextmenu listener on <tbody> instead of three
  // closures (plus an Icon component) per rendered cell: a scroll step that
  // swaps in 40 rows × 30 columns no longer allocates ~3,600 handlers. Each
  // cell carries data-r (its liveRows index), data-c (original column index),
  // data-p (display position) and data-k (kind: d = parked draft, u = nested
  // change under it, n = NULL, j = JSON, p = plain). The virtual row position
  // the keyboard cursor uses is resolved from the window on click, so a
  // scroll step never rewrites the rows that stay mounted.
  type CellHit = { idx: number; ci: number; pos: number; vpos: number; kind: string; expand: boolean };
  function cellHit(e: Event): CellHit | null {
    const target = e.target instanceof Element ? e.target : null;
    const td = target?.closest<HTMLElement>('td[data-c]');
    if (!td) return null;
    return {
      idx: Number(td.dataset.r),
      ci: Number(td.dataset.c),
      pos: Number(td.dataset.p),
      vpos: rowPos(Number(td.dataset.r)),
      kind: td.dataset.k ?? 'p',
      expand: !!target?.closest('.cell-expand'),
    };
  }
  /** viewRows position of the mounted row showing liveRows[idx]. */
  function rowPos(idx: number): number {
    const w = windowRows.findIndex((e) => e.idx === idx);
    return w < 0 ? Number.NaN : startIdx + w;
  }
  function cellValue(h: CellHit): unknown {
    return liveRows[h.idx]?.[h.ci];
  }
  function onBodyClick(e: MouseEvent): void {
    const h = cellHit(e);
    if (!h) return;
    anchor = !h.expand && e.shiftKey ? (anchor ?? focusCell) : null;
    focusCell = { r: h.vpos, c: h.pos };
    // Modal restores its opener. The grid owns the roving cursor even if
    // WebKit didn't focus a clicked cell or the expand button disappears.
    if (!mini) scrollEl?.focus({ preventScroll: true });
    if (h.expand) flow.openCell(cellValue(h), h.idx, h.ci);
  }
  function onBodyMouseDown(e: MouseEvent): void {
    const h = e.button === 0 ? cellHit(e) : null;
    if (e.shiftKey && h) e.preventDefault(); // Shift+click extends the range, not a text selection
    rangeFrom = h && !e.shiftKey ? { r: h.vpos, c: h.pos } : null;
  }
  function onBodyMouseOver(e: MouseEvent): void {
    if (!rangeFrom || e.buttons !== 1) return void (rangeFrom = null);
    const h = cellHit(e);
    if (!h || (h.vpos === focusCell?.r && h.pos === focusCell?.c)) return;
    window.getSelection()?.removeAllRanges();
    anchor = rangeFrom;
    focusCell = { r: h.vpos, c: h.pos };
  }
  function onBodyDblClick(e: MouseEvent): void {
    const h = cellHit(e);
    if (!h || h.expand) return;
    if (h.kind === 'u' || result.columns[h.ci]?.binary) {
      flow.openCell(cellValue(h), h.idx, h.ci);
    } else if (h.kind === 'j') {
      flow.openCell(cellValue(h), h.idx, h.ci);
      flow.startViewerEdit();
    } else {
      flow.beginEdit(h.idx, h.ci);
    }
  }
  function onBodyContextMenu(e: MouseEvent): void {
    const h = cellHit(e);
    if (h) oncellmenu(e, h.ci, cellValue(h), h.idx);
  }
  /** Editability per ORIGINAL column index, derived once per result/flow
   *  change instead of re-asked by every rendered cell. */
  const editableCols = $derived(result.columns.map((_c, ci) => flow.isEditableCell(ci)));
  /** Skip the per-cell pending lookups entirely while nothing is parked. */
  const anyPending = $derived(flow.pending.size > 0);
  /** Sticky-header height the top of a row must clear to be visible. */
  const HEAD_H = $derived(filterRow ? 70 : 40);

  // Roving keyboard focus is positional — a new result invalidates it.
  $effect(() => { void result; [focusCell, anchor] = [null, null]; });
  // Report the row and column under the cursor (drives row-detail & footer stats).
  $effect(() => {
    const r = focusCell?.r;
    const c = focusCell?.c;
    onfocusrow?.(r === undefined ? null : (viewRows[r]?.idx ?? null));
    onfocuscol?.(c === undefined ? null : (cols[c] ?? null));
  });

  // ── Body cells (imperative, see grid-cells.ts) ─────────────────────────────
  // The cursor as a liveRows index, so a mounted row's cells never depend on
  // their window position (`startIdx`) — a scroll step leaves them alone.
  const focusIdx = $derived(focusCell ? (viewRows[focusCell.r]?.idx ?? null) : null);

  /** Fill a body row's data cells. Runs in the row's attachment effect: it
   *  re-runs (rebuilding that row) when anything the cells' markup reads
   *  changes — columns / order / kinds / editability, the open editor's
   *  position, parked drafts, the search needle, Expand-JSON. Widths and focus
   *  are read untracked so a column drag or arrow key rebuilds nothing. */
  function rowCells(row: unknown[], idx: number): Attachment<HTMLTableRowElement> {
    return (tr) => {
      const order = cols;
      const pc = pinCount;
      const cs = colStart;
      const ce = colEnd;
      const columns = result.columns;
      const kindsNow = kinds;
      const editableNow = editableCols;
      const pinsNow = pinOffsets;
      const pendingOn = anyPending;
      const ed = flow.editing;
      const editCol = ed && ed.rowIdx === idx ? ed.colIdx : -1;
      const needle = filtering ? searchLc : null;
      const expand = expandJson;
      const pv = new Array<string | undefined>(order.length);
      const under = new Array<boolean>(order.length);
      const inView = (p: number): boolean => p < pc || (p >= cs && p < ce);
      for (let p = 0; p < pc; p++) {
        const ci = order[p];
        pv[p] = pendingOn ? flow.pendingValue(idx, ci) : undefined;
        under[p] = pendingOn && pv[p] === undefined ? flow.hasPendingUnder(idx, columns[ci].name) : false;
      }
      for (let p = cs; p < ce; p++) {
        const ci = order[p];
        pv[p] = pendingOn ? flow.pendingValue(idx, ci) : undefined;
        under[p] = pendingOn && pv[p] === undefined ? flow.hasPendingUnder(idx, columns[ci].name) : false;
      }
      untrack(() => {
        const sig: unknown[] = [row, order, columns, kindsNow, editableNow, pinsNow, editCol, editCol >= 0 ? ed : null, needle, expand];
        const prev = rowState.get(tr);
        const reuse = prev && !pendingOn && !prev.pending && sameSig(prev.sig, sig) ? prev.cells : null;
        const focusPos = focusIdx === idx ? (focusCell?.c ?? -1) : -1;
        const cells = new Map<number, HTMLTableCellElement>();
        const keptPinned: HTMLTableCellElement[] = [];
        const keptUnpinned: HTMLTableCellElement[] = [];
        if (prev) {
          for (const pad of prev.pads) pad.remove();
          for (const [pos, td] of prev.cells) if (!reuse || !inView(pos)) td.remove();
        }
        if (reuse) {
          for (let pos = 0; pos < pc; pos++) {
            const td = reuse.get(pos);
            if (td) {
              cells.set(pos, td);
              keptPinned.push(td);
            }
          }
          for (let pos = cs; pos < ce; pos++) {
            const td = reuse.get(pos);
            if (td) {
              cells.set(pos, td);
              keptUnpinned.push(td);
            }
          }
        }
        const buildAt = (pos: number): HTMLTableCellElement => {
          const ci = order[pos];
          const td =
            ci === editCol
              ? editorCell(flow, ci, pos, widthStyle(widthFor(ci)), (r, step) => editNextCell(r, ci, step), focusEditor)
              : buildCell(gridValue(result, ci, row[ci]), idx, ci, pos, {
                  kind: kindsNow[ci],
                  editable: editableNow[ci],
                  widthCh: widthsCh[ci],
                  pv: pv[pos],
                  pendingUnder: under[pos],
                  needle,
                  expandJson: expand,
                  focused: pos === focusPos,
                  pinLeftCh: pinsNow.get(ci) ?? null,
                });
          // Late metadata can replace the focused cell without moving focus.
          if (pos === focusPos && ci !== editCol && !mini) describeActiveCell(td, pos, columns[ci]?.name ?? '', activeCellDomId);
          cells.set(pos, td);
          return td;
        };
        const pads: HTMLTableCellElement[] = [];
        const leadSpan = cs - pc;
        if (pc === 0) {
          const firstKept = keptUnpinned.length ? Number(keptUnpinned[0].dataset.p) : ce;
          const front = document.createDocumentFragment();
          const back = document.createDocumentFragment();
          if (leadSpan > 0) pads.push(front.appendChild(hpadCell(leadSpan)));
          for (let pos = cs; pos < ce; pos++) {
            if (cells.has(pos)) continue;
            (pos < firstKept ? front : back).append(buildAt(pos));
          }
          if (ce < order.length) pads.push(back.appendChild(hpadCell(order.length - ce)));
          tr.insertBefore(front, keptUnpinned[0] ?? null);
          if (keptUnpinned.length) keptUnpinned[keptUnpinned.length - 1].after(back);
          else tr.append(back);
        } else {
          // Rebuild ordering cleanly around pinned prefix + leading spacer + windowed cells + trailing spacer.
          const frag = document.createDocumentFragment();
          for (let pos = 0; pos < pc; pos++) frag.append(cells.get(pos) ?? buildAt(pos));
          if (leadSpan > 0) pads.push(frag.appendChild(hpadCell(leadSpan)));
          for (let pos = cs; pos < ce; pos++) frag.append(cells.get(pos) ?? buildAt(pos));
          if (ce < order.length) pads.push(frag.appendChild(hpadCell(order.length - ce)));
          tr.append(frag);
        }
        rowState.set(tr, { sig, cells, pads, pending: pendingOn });
      });
      // Cells stay for the next run to reuse; an unmounted row takes them
      // with it. A replaced row value (`row` in the signature) rebuilds.
    };
  }
  /** Per mounted row: the cells `rowCells` built last and what they were built from. */
  const rowState = new WeakMap<
    HTMLTableRowElement,
    { sig: unknown[]; cells: Map<number, HTMLTableCellElement>; pads: HTMLTableCellElement[]; pending: boolean }
  >();
  /** Keep a row's cell widths in step with auto widths / drag-resizes. */
  const rowWidths: Attachment<HTMLTableRowElement> = (tr) => {
    const styles = widthStyles;
    const tds = tr.cells;
    // cells[0] is the row-number column; data cells carry their display
    // position (the column window may start past 0, behind a spacer).
    for (let i = 1; i < tds.length; i++) {
      const td = tds[i];
      const p = td.dataset.p;
      if (p === undefined) continue;
      const style = styles[Number(p)];
      if (style !== undefined && td.getAttribute('style') !== style) td.setAttribute('style', style);
    }
  };

  // The grid's accessible active cell. Cells are plain DOM (grid-cells.ts), so
  // the one focused cell is given an id + an `aria-label` carrying its column
  // name and value, and the focusable grid frame points at it with
  // `aria-activedescendant` — a screen reader hears "id: 42", not a bare "42".
  const uid = $props.id();
  const activeCellDomId = `${uid}-active-cell`;
  let activeCellId = $state<string | undefined>(undefined);

  // Move the keyboard ring. Rows built later pick it up in `rowCells`; the
  // window is read so a rebuilt row/column re-applies the ring + the aria bits.
  // The range is painted the same way (`aria-selected` names its cells).
  $effect(() => {
    const r = focusIdx;
    const c = focusCell?.c;
    const el = scrollEl;
    const g = range;
    const vpos = new Map(windowRows.map((w, i) => [w.idx, startIdx + i]));
    void colStart;
    void colEnd;
    if (!el) return;
    paintRange(el, g, vpos);
    const name = c === undefined ? '' : (result.columns[cols[c]]?.name ?? '');
    activeCellId = paintFocus(el, r, c, mini ? null : name, activeCellDomId);
  });

  function ensureRowVisible(r: number): void {
    if (!scrollEl) return;
    const top = r * ROW_H;
    if (top < scrollEl.scrollTop) scrollEl.scrollTop = top;
    else if (top + ROW_H > scrollEl.scrollTop + viewportH - HEAD_H)
      scrollEl.scrollTop = top + ROW_H - viewportH + HEAD_H;
  }

  /** Open the cell context menu for the focused cell, anchored to its element
   *  (a synthetic MouseEvent carries the coordinates ctxMenu positions by). */
  function openFocusMenu(): void {
    if (!focusCell || !result) return;
    const entry = viewRows[focusCell.r];
    if (!entry) return;
    const ci = cols[focusCell.c];
    const rect = scrollEl?.querySelector('td.kbd-focus')?.getBoundingClientRect();
    const ev = new MouseEvent('contextmenu', {
      clientX: rect ? rect.left + Math.min(rect.width, 160) / 2 : 80,
      clientY: rect ? rect.bottom - 2 : 80,
    });
    oncellmenu(ev, ci, entry.row[ci], entry.idx);
  }
  function onGridKeydown(e: KeyboardEvent): void {
    // Inline editors consume Enter/Escape before the event reaches the grid.
    // Committing clears flow.editing synchronously; don't reopen that cell.
    if (e.defaultPrevented || (e.target as HTMLElement | null)?.closest('.cell-expand')) return;
    if (mini || !result || flow.filterStale || flow.editing || flow.reviewSql || flow.viewer || flow.docEditor) return;
    // Typing in the filter row must not move the cell cursor.
    if ((e.target as HTMLElement | null)?.closest('.filter-row')) return;
    if ((e.metaKey || e.ctrlKey) && !e.altKey && e.code === 'KeyS' && flow.pendingCells > 0) return void (e.preventDefault(), flow.reviewPending()); // C-291
    const nRows = viewRows.length;
    const nCols = cols.length; // display positions (hidden columns are not in `cols`)
    if (nRows === 0 || nCols === 0) return;
    const cur = focusCell ?? { r: 0, c: 0 };
    const page = Math.max(1, Math.floor((viewportH - HEAD_H) / ROW_H) - 1);
    const setFocus = (r: number, c: number): void => {
      anchor = e.shiftKey ? (anchor ?? cur) : null;
      focusCell = {
        r: Math.max(0, Math.min(nRows - 1, r)),
        c: Math.max(0, Math.min(nCols - 1, c)),
      };
      ensureRowVisible(focusCell.r);
      ensureColVisible(focusCell.c);
      e.preventDefault();
    };
    const to = navTarget(e.key, e.metaKey || e.ctrlKey, cur, !focusCell, nRows, nCols, page);
    if (to) return setFocus(to.r, to.c);
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'z') return void (flow.undoRedo(e.shiftKey ? 1 : -1) && e.preventDefault()); // C-271: drafts
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'a') return void (selectAll() && e.preventDefault()); // C-216 (the macOS menu ⌘A arrives through registerSelectAll)
    if (!focusCell) return;
    const entry = viewRows[focusCell.r];
    if (!entry) return;
    const ci = cols[focusCell.c];
    const v = entry.row[ci];
    if (e.key === 'Enter' || e.key === 'F2') {
      e.preventDefault();
      if ((flow.isEditableCell(ci) || (flow.hasDeferredTarget && flow.canModify)) && !isComplex(v)) flow.beginEdit(entry.idx, ci, undefined, range && selCells()); // over a range: a bulk edit (C-279)
      else flow.openCell(v, entry.idx, ci);
      return;
    }
    // Type-to-edit: a printable key opens the editor holding that key.
    if (e.key.length === 1 && !e.metaKey && !e.ctrlKey && !e.altKey && !e.isComposing && flow.isEditableCell(ci) && !isComplex(v)) {
      e.preventDefault();
      flow.beginEdit(entry.idx, ci, e.key, range && selCells());
      caretAtEnd = true;
      return;
    }
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'v' && flow.editable && scrollEl) return catchPaste(scrollEl, pasteText);
    if ((e.key === 'Delete' || e.key === 'Backspace') && flow.editable) return void (e.preventDefault(), flow.selected.size ? flow.deleteSelected() : flow.parkCells(selCells().map((c) => ({ ...c, value: null })))); // C-280
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'c' && range) {
      e.preventDefault(); forgetCopy();
      const n = (range.r1 - range.r0 + 1) * (range.c1 - range.c0 + 1);
      const block = rangeTsv(range, (r) => viewRows[r]?.row, cols, cellStr);
      if (/\d{8}/.test(block) || /\d+\.\d+/.test(block)) void copyNumericText(block, `${n} cells copied as TSV`, true);
      else void copyWithToast(block, ['Copied', `${n} cells copied as TSV`]);
      return;
    }
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'c') {
      // A real text selection keeps the native copy.
      if (window.getSelection()?.toString()) return;
      e.preventDefault();
      const text = v === null || v === undefined ? '' : cellStr(gridValue(result, ci, v));
      if (precisionRisk(text)) return void copyNumericText(text, 'Cell value copied', false);
      rememberCopy(text, v === null || v === undefined ? null : text); // NULL pastes back as NULL (C-288)
      void copyWithToast(text, ['Copied', 'Cell value copied']);
      return;
    }
    if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
      e.preventDefault();
      openFocusMenu();
      return;
    }
    if (e.key === 'Escape') [anchor, focusCell] = anchor ? [null, focusCell] : [null, null];
  }
  function selectAll(): boolean { if (mini || flow.filterStale || !viewRows.length || !cols.length) return false; [anchor, focusCell] = [{ r: 0, c: 0 }, { r: viewRows.length - 1, c: cols.length - 1 }]; return true; }
  /** The range's cells, else the cursor's — or just `at` when it lies outside the range — as liveRows / result-column indexes in view order. */
  export function selCells(at?: { rowIdx: number; colIdx: number }): { rowIdx: number; colIdx: number }[] {
    const g = range, rows = g ? viewRows.slice(g.r0, g.r1 + 1) : [], cs = g ? cols.slice(g.c0, g.c1 + 1) : [];
    if (!g || (at && !(cs.includes(at.colIdx) && rows.some((v) => v.idx === at.rowIdx)))) return at ? [at] : focusCell && viewRows[focusCell.r] ? [{ rowIdx: viewRows[focusCell.r].idx, colIdx: cols[focusCell.c] }] : [];
    return rows.flatMap((v) => cs.map((colIdx) => ({ rowIdx: v.idx, colIdx })));
  }
  /** C-270: park pasted TSV from the range's corner (or the cursor) as drafts, one undo step. */
  function pasteText(text: string): void {
    const at = range ? { r: range.r0, c: range.c0 } : focusCell;
    let plan: PastePlan;
    try {
      plan = planPaste(clipboardBlock(text), at!, range, viewRows.length, cols.length, (p) => editableCols[cols[p.c]] && !isComplex(viewRows[p.r].row[cols[p.c]]));
    } catch (err) { return void toastError('Couldn’t paste', err); }
    const bad = flow.parkCells(plan.cells.map((x) => ({ rowIdx: viewRows[x.r].idx, colIdx: cols[x.c], value: x.value }))); // checked per column (C-273)
    toasts.info(`Pasted ${plural(plan.cells.length - bad, 'cell')}`, pasteNote(plan) ?? 'Nothing is written until you review & apply.');
  }
  function gridFrame(el: HTMLDivElement, p: { mini: boolean; active: string | undefined }) {
    const sync = (v: { mini: boolean; active: string | undefined }) => {
      if (v.mini) el.removeAttribute('tabindex'); else el.tabIndex = 0;
      if (v.active) el.setAttribute('aria-activedescendant', v.active); else el.removeAttribute('aria-activedescendant');
    };
    sync(p); el.addEventListener('keydown', onGridKeydown);
    const offSelectAll = registerSelectAll(el, selectAll);
    return { update: sync, destroy() { el.removeEventListener('keydown', onGridKeydown); offSelectAll(); } };
  }
  function gridBody(el: HTMLTableSectionElement) {
    const on: [string, (e: MouseEvent) => void][] = [['click', onBodyClick], ['dblclick', onBodyDblClick], ['contextmenu', onBodyContextMenu], ['mousedown', onBodyMouseDown], ['mouseover', onBodyMouseOver]];
    for (const [t, f] of on) el.addEventListener(t, f as EventListener);
    return { destroy() { for (const [t, f] of on) el.removeEventListener(t, f as EventListener); } };
  }
</script>
<div class="grid-scroll" class:mini data-grid-frame={mini ? undefined : ''} bind:this={scrollEl} onscroll={onScroll} use:gridFrame={{ mini, active: activeCellId }} role={mini ? undefined : 'group'} aria-label={mini ? undefined : 'Results grid — arrow keys move, Enter edits or expands, ⌘C copies the cell, Shift+F10 opens the row menu'}>
  <table
    class="grid mono"
    class:expanded={expandJson}
    class:mini
    class:hv={hvirt}
    role={mini ? undefined : 'grid'}
    aria-rowcount={mini ? undefined : liveRows.length + 1}
    aria-colcount={mini ? undefined : cols.length + 1}
    style="--last:{cols.length}; --row-h:{ROW_H}px; --rn-w:calc({rnCh}ch + 30px + var(--rn-dup, 0px))"
  >
    {#if hvirt}
      <!-- Column window on: the widths live here (fixed layout), so the header
           can mount only the columns in view. -->
      <colgroup>
        <col class="rn-col" />
        {#each cols as ci (ci)}<col style="width:{widthsCh[ci]}ch" />{/each}
      </colgroup>
    {/if}
    <thead>
      <tr aria-rowindex={mini ? undefined : 1}>
        <th class="rownum" aria-colindex={mini ? undefined : 1}>
          <!-- The checkbox slot is ALWAYS reserved (see the layout-stability note). -->
          <span class="sel-slot">
            {#if !mini}
              <input
                class="sel-box"
                type="checkbox"
                checked={flow.allInViewSelected} disabled={flow.filterStale}
                onchange={() => flow.toggleAllInView()}
                title="Select all rows in view"
                aria-label="Select all rows"
              />
            {/if}
          </span>
          <span class="rownum-n">#</span>
        </th>
        {#each pinnedHeadCols as ci, pos (ci)}{@render headCell(ci, pos)}{/each}
        {#if colStart > pinCount}<th class="hpad" colspan={colStart - pinCount} aria-hidden="true"></th>{/if}
        {#each headCols as ci, k (ci)}{@render headCell(ci, colStart + k)}{/each}
        {#if colEnd < cols.length}<th class="hpad" colspan={cols.length - colEnd} aria-hidden="true"></th>{/if}
        <th class="fill" aria-hidden="true"></th><!-- takes a narrow result's spare width (not `#`) -->
      </tr>
      {#if filterRow && !mini}
        <tr class="filter-row">
          <td class="rownum"><Icon name="filter" size={12} /></td>
          {#each pinnedHeadCols as ci (ci)}{@render filterCell(ci)}{/each}
          {#if colStart > pinCount}<td class="hpad" colspan={colStart - pinCount} aria-hidden="true"></td>{/if}
          {#each headCols as ci (ci)}{@render filterCell(ci)}{/each}
          {#if colEnd < cols.length}<td class="hpad" colspan={cols.length - colEnd} aria-hidden="true"></td>{/if}
        </tr>
      {/if}
    </thead>
    <tbody use:gridBody>
      {#if padTop > 0}
        <tr class="spacer" aria-hidden="true"><td colspan={cols.length + 1} style="height:{padTop}px"></td></tr>
      {/if}
      {#each windowRows as { row, idx } (idx)}
        <!-- Data cells are appended by `rowCells` (plain DOM, see grid-cells.ts);
             clicks / double-clicks / context menus on them are delegated to
             <tbody> (data-r row, data-c column, data-p display position,
             data-k cell kind). -->
        <tr
          class:odd={idx % 2 === 1}
          class:selected={flow.selected.has(idx)}
          class:cursor={focusIdx === idx}
          aria-rowindex={mini ? undefined : idx + 2}
          {@attach rowCells(row, idx)}
          {@attach rowWidths}
        >
          <td class="rownum" data-find-skip aria-colindex={mini ? undefined : 1}>
            <span class="sel-slot">
              {#if !mini}
                <input
                  class="sel-box"
                  type="checkbox"
                  checked={flow.selected.has(idx)} disabled={flow.filterStale}
                  onclick={(e) => flow.toggleRow(idx, e)}
                  title="Select row (shift-click for a range)"
                  aria-label="Select row {idx + 1}"
                />
              {/if}
            </span>
            <span class="rownum-n">{idx + 1}</span>
            <!-- Redis has no insert builder (a "row" is a key), so no duplicate. -->
            {#if flow.editable && flow.engine !== 'redis'}
              <button
                class="row-dup"
                title="Duplicate row (review INSERT before running)"
                aria-label="Duplicate row"
                onclick={() => flow.duplicateRow(idx)}
              >
                <Icon name="plus" size={12} />
              </button>
            {/if}
          </td>
        </tr>
      {/each}
      {#if padBottom > 0}
        <tr class="spacer" aria-hidden="true"><td colspan={cols.length + 1} style="height:{padBottom}px"></td></tr>
      {/if}
    </tbody>
  </table>
  {#if !mini && viewRows.length === 0 && liveRows.length > 0}
    <div class="grid-nomatch">No rows match the current filters.</div>
  {/if}
</div>
{#snippet headCell(ci: number, pos: number)}
  {@const c = result.columns[ci]}
  {@const isPk = flow.editable && flow.editPkCols.includes(c.name)}
  {@const fkTargets = fkTargetByCol.get(c.name)}
  {@const pinCh = pinOffsets.get(ci) ?? null}
  <th use:rowMenu
    title={mini ? (c.type_hint ?? undefined) : `${c.name}${c.type_hint ? ` · ${c.type_hint}` : ''}${fkTargets ? ` · FK → ${fkTargets.join(', ')}` : ''}${zoneOf(c) ? `. ${zoneOf(c)?.note}` : ''} — click to sort, drag to reorder, right-click for more`}
    class:pk={isPk} class:pinned={pinCh !== null} class:sortable={!mini} class:sorted={sortCol === ci} class:num={kinds[ci] === 'num'}
    class:drop-before={dropAt === pos && dragFrom !== null && dragFrom > pos}
    class:drop-after={dropAt === pos && dragFrom !== null && dragFrom < pos}
    aria-sort={sortCol === ci ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}
    aria-colindex={mini ? undefined : pos + 2}
    style={widthStyle(widthFor(ci), pinCh)}
    oncontextmenu={(e) => openHeaderMenu(e, ci)} ondragover={(e) => onHeadDragOver(e, pos)} ondrop={(e) => onHeadDrop(e, pos)}
  >
    {#if mini}
      <span class="th-inner one-line"><span class="th-name">{c.name}</span>{#if c.type_hint}<span class="th-type">{c.type_hint}</span>{/if}</span>
    {:else}
      <button class="th-sort" type="button" draggable="true" ondragstart={(e) => onHeadDragStart(e, pos)} ondragend={onHeadDragEnd} onclick={(e) => oncyclesort(ci, e.shiftKey)} title="Sort — Shift+click adds a secondary sort">
        <span class="th-inner">
          <span class="th-line">
            {#if pinCh !== null}<span class="th-pin" title="Pinned column"><Icon name="pin" size={12} /></span>{/if}
            <span class="th-name">{c.name}</span>
            {#if isPk}<span class="th-pk" title={flow.engine === 'mongodb' ? 'Document key: a change is reviewed as a copy under the new _id, then a delete of the old one' : flow.editByUniqueKey ? 'Unique key, identifies the row (read-only)' : 'Primary key (read-only)'}>{flow.editByUniqueKey ? 'KEY' : 'PK'}</span>{/if}
            {#if fkTargets && fkTargets.length > 0}<span class="th-fk" title="Foreign key → {fkTargets.join(', ')}">FK</span>{/if}
            <span class="th-sort-ind" class:on={sortCol === ci || !!thenMark(ci)} aria-hidden="true">{sortCol === ci ? (sortDir === 'asc' ? '▲' : '▼') : thenMark(ci) || '↕'}</span>
          </span>
          <span class="th-type">{c.type_hint ?? ' '}{#if zoneOf(c)}<span class="th-zone" data-testid="db-col-zone">&nbsp;· {zoneOf(c)?.label}</span>{/if}</span>
        </span>
      </button>
      <span role="presentation" class="th-resize" class:active={dragCol === ci} title="Drag to resize · double-click to fit"
        onpointerdown={(e) => startResize(e, ci)} onpointermove={onResizeMove} onpointerup={endResize} onpointercancel={endResize} ondblclick={() => resetWidth(ci)}></span>
    {/if}
  </th>
{/snippet}
{#snippet filterCell(ci: number)}
  {@const c = result.columns[ci]}
  {@const pinCh = pinOffsets.get(ci) ?? null}
  <td class:pinned={pinCh !== null} style={widthStyle(widthFor(ci), pinCh)}>
    <input dir="ltr" class="col-filter mono" type="text" spellcheck="false" autocomplete="off" placeholder="Filter…" value={colFilters[ci] ?? ''}
      aria-label="Filter {c.name}" title="Contains · =exact · >n <n · NULL · !NULL"
      oninput={(e) => oncolfilter?.(ci, e.currentTarget.value)} onfocus={() => oncolfocus?.(ci)} onblur={() => oncolfocus?.(null)} />
  </td>
{/snippet}
<style>
  .grid-scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
    /* Reserve the scrollbar gutter up front: a result that grows past the
       viewport must not narrow the grid by a scrollbar's width mid-render. */
    scrollbar-gutter: stable;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    position: relative;
    /* A relayout boundary: its box comes from the flex chain, never from the
       table, so a scroll step's row swap re-lays the table only — not every
       flex ancestor (and the editor beside it) up to the page root. That walk
       was ~5 ms of each 300 px step in WebKit. */
    contain: strict;
  }
  .grid-scroll.mini {
    scrollbar-gutter: auto;
    /* Mini grids size to their rows. */
    contain: none;
  }
  .grid-scroll:focus {
    outline: none;
  }
  .grid-scroll:focus-visible {
    outline: 1px solid color-mix(in srgb, var(--accent-text) 55%, transparent);
    outline-offset: -1px;
  }
  /* Roving keyboard cell cursor (see onGridKeydown). */
  .grid tbody :global(td.kbd-focus) {
    outline: 1.5px solid var(--accent-text);
    outline-offset: -1.5px;
  }
  .grid {
    border-collapse: separate;
    border-spacing: 0;
    table-layout: fixed;
    width: max-content;
    min-width: 100%;
    user-select: text;
  }
  /* Column window on (see HVIRT_MIN): fixed layout from the <colgroup>. A
     definite (tiny) width makes the table fixed-layout; its used width is
     then the sum of the column widths (or 100% when that is narrower). */
  .grid.hv {
    table-layout: fixed;
    width: 1px;
  }
  .grid col { font-size: var(--fs-s); }
  .grid col.rn-col { width: var(--rn-w); }
  .grid thead th.hpad, .grid thead th.fill, .filter-row td.hpad { padding: 0; }
  .grid thead th {
    position: sticky;
    top: 0;
    z-index: 2;
    height: 40px;
    box-sizing: border-box;
    text-align: start;
    padding: 4px 10px;
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
    border-inline-end: 1px solid color-mix(in srgb, var(--border) 70%, transparent);
    font-size: var(--fs-s);
    white-space: nowrap;
    vertical-align: middle;
    overflow: hidden;
  }
  .grid.mini thead th {
    height: 28px;
  }
  /* When sortable, the header content lives in a button that fills the cell. */
  .grid thead th.sortable {
    padding: 0;
  }
  .grid thead th.sorted {
    background: color-mix(in srgb, var(--accent) 10%, var(--surface-2));
  }
  .grid thead th.drop-before {
    box-shadow: inset 2px 0 0 var(--accent);
  }
  .grid thead th.drop-after {
    box-shadow: inset -2px 0 0 var(--accent);
  }
  .th-sort {
    display: flex;
    align-items: center;
    width: 100%;
    height: 100%;
    /* leave a sliver on the right for the resize handle */
    padding-block: 4px; padding-inline: 10px 12px;
    border: none;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .th-sort:hover {
    background: var(--hover);
  }
  .th-sort:focus-visible {
    outline: 1.5px solid var(--accent-text);
    outline-offset: -2px;
  }
  .th-inner {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    width: 100%;
  }
  .th-inner.one-line {
    flex-direction: row;
    align-items: baseline;
    gap: 6px;
  }
  .th-line {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }
  th.num .th-line {
    justify-content: flex-end;
  }
  th.num .th-type {
    text-align: end;
  }
  .th-name {
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    min-width: 0;
  }
  .th-sort-ind {
    flex: 0 0 auto;
    font-size: var(--fs-xs);
    line-height: 1;
    color: var(--text-dim);
    opacity: 0;
    transition: opacity var(--dur-fast) ease-out;
  }
  .th-sort:hover .th-sort-ind {
    opacity: 0.6;
  }
  .th-sort-ind.on {
    opacity: 1;
    color: var(--accent-text);
  }
  .th-pk {
    flex: 0 0 auto;
    font-size: var(--fs-xs);
    font-weight: 600;
    line-height: 14px;
    padding: 0 4px;
    border-radius: var(--radius-s);
    color: var(--accent-text);
    background: var(--accent-soft);
  }
  .th-fk {
    flex: 0 0 auto;
    font-size: var(--fs-xs);
    font-weight: 600;
    line-height: 14px;
    padding: 0 4px;
    border-radius: var(--radius-s);
    color: var(--info);
    background: var(--info-soft);
  }
  .th-pin {
    flex: 0 0 auto;
    display: inline-flex;
    color: var(--accent-text);
  }
  .grid thead th.pinned,
  .filter-row td.pinned {
    position: sticky;
    z-index: 3;
    background: var(--surface-2);
    border-inline-end: 1px solid var(--border-strong);
  }
  .grid tbody :global(td.pinned) {
    position: sticky;
    z-index: 1;
    background: var(--surface);
    border-inline-end: 1px solid var(--border-strong);
  }
  .grid tbody tr.odd :global(td.pinned) {
    background: color-mix(in srgb, var(--text) 2.5%, var(--surface));
  }
  .grid tbody tr:not(.spacer):hover :global(td.pinned) {
    background: linear-gradient(var(--hover), var(--hover)), var(--surface);
  }
  .th-type {
    font-weight: 400;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Drag handle on the header's right edge. */
  .th-resize {
    position: absolute;
    top: 0;
    inset-inline-end: -3px;
    width: 7px;
    height: 100%;
    cursor: col-resize;
    z-index: 4;
    touch-action: none;
  }
  .th-resize::after {
    content: '';
    position: absolute;
    top: 6px;
    bottom: 6px;
    inset-inline-start: 3px;
    width: 1px;
    background: transparent;
  }
  .th-resize:hover::after,
  .th-resize.active::after {
    background: var(--accent);
  }
  /* ── Filter row (sticky under the header) ── */
  .filter-row td {
    position: sticky;
    top: 40px;
    z-index: 2;
    height: 30px;
    box-sizing: border-box;
    padding: 4px 6px;
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
    border-inline-end: 1px solid color-mix(in srgb, var(--border) 70%, transparent);
  }
  .filter-row td.rownum {
    z-index: 3;
    text-align: center;
    color: var(--text-dim);
  }
  .col-filter {
    width: 100%;
    height: 22px;
    box-sizing: border-box;
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-xs);
  }
  .col-filter::placeholder {
    color: var(--text-dim);
  }
  .col-filter:focus {
    outline: none;
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  .grid :global(td) {
    padding: 4px 10px;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
    border-inline-end: 1px solid color-mix(in srgb, var(--border) 45%, transparent);
    font-size: var(--fs-s);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    vertical-align: middle;
    color: var(--text);
  }
  /* Fixed row height keeps the virtualization math exact (ROW_H in script). */
  .grid tbody :global(td) {
    box-sizing: border-box;
    padding-block: var(--sp-1);
    height: 26px;
  }
  /* Expand-JSON mode: taller uniform rows (matches ROW_H via --row-h) so the
     virtualization math stays exact; complex cells pretty-print + wrap. */
  .grid.expanded tbody tr:not(.spacer) :global(td) {
    height: var(--row-h);
    vertical-align: top;
  }
  .grid.expanded :global(.cell.json.wrap) {
    white-space: pre-wrap;
    overflow: auto;
    line-height: 1.4;
  }
  /* Numbers: right-aligned, tabular figures so digits line up. */
  .grid :global(td.num) {
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  /* Stripe by data-row index (not :nth-child) so the pattern stays stable as
     the virtualized window scrolls. */
  .grid tbody tr.odd :global(td) {
    background: color-mix(in srgb, var(--text) 2.5%, var(--surface));
  }
  .grid tbody tr:not(.spacer):hover :global(td) {
    background: var(--hover);
  }
  .grid tbody tr.cursor :global(td) {
    background: color-mix(in srgb, var(--accent) 7%, var(--surface));
  }
  /* Spacer rows reserve scroll height for the off-screen (un-rendered) rows. */
  .grid tbody tr.spacer td {
    padding: 0;
    border: none;
    background: transparent;
    height: auto;
  }
  /* Column-window spacer (see HVIRT_MIN): spans the unrendered columns. */
  .grid tbody :global(td.hpad) {
    padding: 0;
  }
  .rownum {
    color: var(--text-dim);
    text-align: end;
    font-size: var(--fs-xs);
    position: sticky;
    inset-inline-start: 0;
    background: var(--surface-2);
    z-index: 1;
    /* Constant width — see the layout-stability note in the script. */
    width: var(--rn-w);
    min-width: var(--rn-w);
    max-width: var(--rn-w);
    box-sizing: border-box;
    padding-inline: 6px 8px !important;
    font-variant-numeric: tabular-nums;
  }
  .grid tbody tr.odd td.rownum,
  .grid tbody tr:not(.spacer):hover td.rownum {
    background: linear-gradient(var(--hover), var(--hover)), var(--surface-2); /* --hover is a tint: on the opaque fill, or what scrolls under shows through */
  }
  .grid thead .rownum {
    z-index: 3;
  }
  .grid.mini .rownum {
    --rn-w: 5ch;
  }
  .grid.mini .sel-slot {
    display: none;
  }
  .sel-slot {
    display: inline-flex;
    align-items: center;
    float: inline-start;
    width: 16px;
    height: 17px;
  }
  .rownum-n {
    display: inline-block;
  }
  /* Per-row duplicate action: revealed on row hover, anchored to the trailing
   * edge of the # cell so it never covers the selection checkbox. */
  .row-dup {
    position: absolute;
    top: 0;
    bottom: 0;
    inset-inline-end: 0;
    width: 2.2ch;
    display: none;
    align-items: center;
    justify-content: center;
    border: none;
    background: color-mix(in srgb, var(--accent) 14%, var(--surface-2));
    color: var(--accent-text);
    cursor: pointer;
    padding: 0;
  }
  /* Hover is not the only way in: keyboard focus inside the row reveals it
     too, and a no-hover pointer (touch) always shows it. */
  .grid tbody tr:hover .row-dup,
  .grid tbody tr:focus-within .row-dup,
  .grid tbody tr.cursor .row-dup {
    display: flex;
  }
  @media (hover: none) {
    .row-dup { display: flex; }
    .grid { --rn-dup: 2.2ch; } /* touch always shows "+": the gutter makes room so it never covers the number */
    .grid:not(.mini) .rownum { padding-inline-end: calc(2.2ch + 4px) !important; }
  }
  .row-dup:hover {
    background: color-mix(in srgb, var(--accent) 26%, var(--surface-2));
  }
  .sel-box {
    width: 12px;
    height: 12px;
    margin: 0;
    cursor: pointer;
    accent-color: var(--accent);
  }
  .grid tbody tr.selected :global(td),
  .grid tbody :global(td.in-range) {
    background: var(--accent-soft);
  }
  .grid tbody tr.selected:not(.spacer):hover :global(td) {
    background: color-mix(in srgb, var(--accent) 22%, var(--surface));
  }
  /* NULL: a dim italic word, never an empty cell that reads as a bug. */
  .grid :global(.null-glyph) {
    color: var(--text-dim);
    font-style: italic;
    font-size: var(--fs-xs);
    letter-spacing: .06em;
  }
  /* Empty string (""): subtly distinct from NULL so "" vs NULL is immediately legible. */
  /* Plain text keeps its spaces ("a  b" ≠ "a b"); line breaks are a dim ↵ (grid-cells.ts). */
  .grid :global(.cell[data-k='p']) { white-space: pre; }
  .grid :global(.nl-glyph) { color: var(--text-dim); }
  .grid :global(.empty-glyph) {
    display: inline-block;
    padding: 0 var(--sp-1);
    border: 1px dashed var(--border);
    border-radius: var(--radius-s);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-style: italic;
    line-height: 1.3;
  }
  .grid :global(.cell.bool) {
    color: var(--text);
  }
  .grid :global(.cell.json) {
    color: var(--accent-text);
    cursor: cell;
  }
  /* Expand-to-viewer affordance, revealed on cell hover (top-right corner). */
  .grid :global(td.cell) {
    position: relative;
  }
  /* The expand glyph is CSS (a masked SVG in currentColor), not an <Icon>
     component per cell. */
  .grid :global(.cell-expand::before) {
    content: '';
    width: 9px;
    height: 9px;
    background: currentColor;
    -webkit-mask: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16' fill='none' stroke='currentColor' stroke-width='1.6' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='M6 2.5H2.5V6M10 2.5h3.5V6M6 13.5H2.5V10M10 13.5h3.5V10'/%3E%3C/svg%3E") center / contain no-repeat;
    mask: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16' fill='none' stroke='currentColor' stroke-width='1.6' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='M6 2.5H2.5V6M10 2.5h3.5V6M6 13.5H2.5V10M10 13.5h3.5V10'/%3E%3C/svg%3E") center / contain no-repeat;
  }
  .grid :global(.cell-expand) {
    position: absolute;
    top: 4px;
    inset-inline-end: 2px;
    display: none;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    padding: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text-dim);
    cursor: pointer;
    box-shadow: -3px 0 5px var(--surface);
  }
  .grid :global(td.cell:hover .cell-expand),
  .grid :global(td.cell:focus-within .cell-expand),
  .grid :global(td.cell.kbd-focus .cell-expand) {
    display: inline-flex;
  }
  /* No hover (touch): the affordance can't wait for a hover that never comes —
     show it on the cell under the cursor / the cursor row. */
  @media (hover: none) {
    .grid tbody tr.cursor :global(td.cell .cell-expand) {
      display: inline-flex;
    }
  }
  .grid :global(.cell-expand:hover) {
    color: var(--accent-text);
    border-color: var(--accent-line);
  }
  .grid :global(.cell.editable) {
    cursor: text;
  }
  .grid :global(.cell.editable:hover) {
    box-shadow: inset 0 0 0 1px var(--accent-line);
  }
  .grid :global(.cell.editing) {
    padding: 0;
    background: var(--surface) !important;
    box-shadow: inset 0 0 0 1.5px var(--accent);
  }
  /* The editor input drops its outline for an inset ring of its own. */
  .grid :global(.cell-input:focus-visible) {
    box-shadow: inset 0 0 0 2px var(--accent-text);
  }
  /* A parked (pending) cell draft: visibly different until reviewed & applied. */
  .grid :global(.cell.dirty) {
    background: var(--warning-soft) !important;
    box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--warning) 55%, transparent);
    font-style: italic;
    cursor: default;
  }
  .grid :global(.cell-input) {
    width: 100%;
    height: 100%;
    border: none; /* ui-guards: allow (next line) — ring: .cell-input:focus-visible below; the guard can’t see into :global */
    outline: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    padding: 4px 10px;
  }
  .grid :global(.cell-input:disabled) {
    opacity: var(--disabled-opacity);
  }
  .grid :global(td mark) {
    background: var(--accent-line);
    color: var(--text);
    border-radius: 2px;
  }
  .grid-nomatch {
    position: sticky;
    inset-inline-start: 0;
    padding: 18px 16px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  /* ───────────────── Phone (≤640px) ─────────────────
     Make sure the grid fills its bounded block and scrolls in BOTH directions
     on touch (the toolbar wrapping lives with ResultsGrid). */
  @media (max-width: 640px) {
    .grid-scroll {
      -webkit-overflow-scrolling: touch;
    }
    .grid thead th {
      font-size: var(--fs-m);
    }
    .grid :global(td),
    .grid col {
      font-size: var(--fs-m);
    }
  }
</style>
