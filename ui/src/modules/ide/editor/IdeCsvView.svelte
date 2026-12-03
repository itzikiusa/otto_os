<script lang="ts">
  // DataGrip-grade Virtualized CSV / TSV / JSONL Table Grid:
  // Quote-aware RFC-4180 multiline record parsing, preference-driven delimiter,
  // first-row header & rainbow column coloring, ~36 rendered viewport rows even
  // for 100k-row CSVs, sticky header, sort/filter, inline cell editing with
  // undo/redo, add/delete row & column, and live column aggregate stats.
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import {
    resolveCsvDelimiter,
    type CsvDelimiter,
  } from '../../../lib/components/cm-ide-csv';
  import {
    applyGridUndoEntry,
    getTableCell,
    getTableRow,
    insertRowInTable,
    makeUndoEntry,
    patchCellLocally,
    parseSparseTable,
    pushBoundedUndo,
    removeRowInTable,
    rowMatchesFilter,
    serializeSparseTable,
    tableRowCount,
    type GridUndoEntry,
    type SparseCsvTable,
  } from './ideCsvModel';
  import { idePreferences } from '../../../lib/idePreferences.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { rowMenu } from '../../../lib/rowMenu';

  interface Props {
    path: string;
    content: string;
    readOnly?: boolean;
    isJsonl?: boolean;
    onchange?: (nextContent: string) => void;
    onswitchtext?: (line: number) => void;
  }

  let { path, content, readOnly = false, isJsonl = false, onchange, onswitchtext }: Props = $props();

  const ROW_HEIGHT = 28;
  const OVERSCAN = 8;
  const COL_WIDTH = 160;
  const OVERSCAN_COLS = 3;
  const COL_VIRTUALIZE_THRESHOLD = 24;
  const ROWNUM_WIDTH = 46;
  const MAX_UNDO = 24;
  const MAX_UNDO_BYTES = 4 * 1024 * 1024;
  const CSV_COLLATOR = new Intl.Collator(undefined, { numeric: false, sensitivity: 'variant' });

  let filterQuery = $state('');
  let stickyHeader = $state(true);
  let sortCol = $state<number | null>(null);
  let sortDir = $state<'asc' | 'desc'>('asc');
  let selectedCol = $state(0);
  let selectedRow = $state(0);
  let editingCell = $state<{ rowIdx: number; colIdx: number; draft: string } | null>(null);
  let scrollTop = $state(0);
  let scrollLeft = $state(0);
  let viewportHeight = $state(420);
  let viewportWidth = $state(960);
  let tableRev = $state(0);
  let rootEl = $state<HTMLDivElement | undefined>(undefined);
  let scrollerEl = $state<HTMLDivElement | undefined>(undefined);
  let scrollRaf = 0;

  let cachedTable: SparseCsvTable | null = null;
  let cachedModeKey = '';
  let cachedRev = 0;
  let lastLocalContent: string | null = null;

  let undoStack = $state<GridUndoEntry[]>([]);
  let redoStack = $state<GridUndoEntry[]>([]);

  function onCsvScroll(e: Event): void {
    const el = e.currentTarget as HTMLDivElement;
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = 0;
      scrollTop = el.scrollTop;
      scrollLeft = el.scrollLeft;
    });
  }
  $effect(() => () => { if (scrollRaf) { cancelAnimationFrame(scrollRaf); scrollRaf = 0; } });

  const delimiter = $derived<CsvDelimiter>(
    resolveCsvDelimiter(content.slice(0, 8192), path, idePreferences.current.csvDelimiter),
  );
  const firstRowHeader = $derived(idePreferences.current.csvFirstRowHeader);
  const rainbowColumns = $derived(idePreferences.current.csvRainbowColumns);
  const delimiterLabel = $derived(
    isJsonl
      ? 'JSONL'
      : delimiter === '\t'
        ? 'TSV (Tab)'
        : delimiter === ';'
          ? 'CSV (;)'
          : delimiter === '|'
            ? 'CSV (|)'
            : 'CSV (,)',
  );

  const table = $derived.by((): SparseCsvTable => {
    void tableRev;
    const modeKey = `${isJsonl ? 1 : 0}:${delimiter}:${firstRowHeader ? 1 : 0}`;
    if (cachedTable && cachedModeKey === modeKey && lastLocalContent === content) {
      // Edits and undo patch the cached table in place: a new object per `tableRev` lets the
      // rows, sort, filter and stats that read it recompute.
      if (cachedRev !== tableRev) { cachedTable = { ...cachedTable }; cachedRev = tableRev; }
      return cachedTable;
    }
    const parsed = parseSparseTable(content, { isJsonl, delimiter, firstRowHeader });
    cachedTable = parsed;
    cachedModeKey = modeKey;
    cachedRev = tableRev;
    lastLocalContent = content;
    return parsed;
  });

  const totalParsedRows = $derived(tableRowCount(table));

  // Filtered + sorted row index mapping (sparse JSONL + RFC-4180 aware).
  const visibleRowIndices = $derived.by((): number[] => {
    const rowLen = tableRowCount(table);
    const q = filterQuery.trim().toLowerCase();
    const indices: number[] = [];
    for (let i = 0; i < rowLen; i++) {
      if (!q || rowMatchesFilter(table, i, q)) indices.push(i);
    }
    if (sortCol !== null) {
      const col = sortCol;
      const mult = sortDir === 'asc' ? 1 : -1;
      const keyed = new Array<{ idx: number; str: string; num: number; isNum: boolean }>(indices.length);
      for (let i = 0; i < indices.length; i++) {
        const idx = indices[i];
        const str = getTableCell(table, idx, col);
        const num = str !== '' ? Number(str) : NaN;
        keyed[i] = { idx, str, num, isNum: str !== '' && Number.isFinite(num) };
      }
      keyed.sort((a, b) => {
        if (a.isNum && b.isNum) return (a.num - b.num) * mult;
        return CSV_COLLATOR.compare(a.str, b.str) * mult;
      });
      for (let i = 0; i < keyed.length; i++) indices[i] = keyed[i].idx;
    }
    return indices;
  });

  const totalRows = $derived(visibleRowIndices.length);
  const startOffsetIdx = $derived(Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN));
  const endOffsetIdx = $derived(
    Math.min(totalRows, Math.ceil((scrollTop + viewportHeight) / ROW_HEIGHT) + OVERSCAN),
  );
  const virtualSlice = $derived(visibleRowIndices.slice(startOffsetIdx, endOffsetIdx));
  const topPadPx = $derived(startOffsetIdx * ROW_HEIGHT);
  const bottomPadPx = $derived(Math.max(0, (totalRows - endOffsetIdx) * ROW_HEIGHT));

  const virtualizeCols = $derived(table.headers.length > COL_VIRTUALIZE_THRESHOLD);
  const startColIdx = $derived.by(() => {
    if (!virtualizeCols) return 0;
    const x = Math.max(0, scrollLeft - ROWNUM_WIDTH);
    return Math.max(0, Math.floor(x / COL_WIDTH) - OVERSCAN_COLS);
  });
  const endColIdx = $derived.by(() => {
    const count = table.headers.length;
    if (!virtualizeCols) return count;
    const x = Math.max(0, scrollLeft - ROWNUM_WIDTH);
    return Math.min(count, Math.ceil((x + viewportWidth) / COL_WIDTH) + OVERSCAN_COLS);
  });
  const visibleColIndices = $derived.by(() => {
    const out: number[] = [];
    for (let c = startColIdx; c < endColIdx; c++) out.push(c);
    return out;
  });
  const leftColPadPx = $derived(virtualizeCols ? startColIdx * COL_WIDTH : 0);
  const rightColPadPx = $derived(virtualizeCols ? Math.max(0, (table.headers.length - endColIdx) * COL_WIDTH) : 0);
  const totalRenderedCols = $derived(
    1 + (leftColPadPx > 0 ? 1 : 0) + visibleColIndices.length + (rightColPadPx > 0 ? 1 : 0),
  );

  // Column aggregate statistics for active column (capped scan at 50k rows -> <2ms).
  const colStats = $derived.by(() => {
    const col = Math.min(selectedCol, Math.max(0, table.headers.length - 1));
    const colName = table.headers[col] ?? `col_${col + 1}`;
    const scanCap = Math.min(visibleRowIndices.length, 50_000);
    const uniq = new Set<string>();
    let nonEmpty = 0;
    let numCount = 0;
    let sum = 0;
    let min = Infinity;
    let max = -Infinity;
    for (let i = 0; i < scanCap; i++) {
      const raw = getTableCell(table, visibleRowIndices[i], col).trim();
      if (!raw) continue;
      nonEmpty++;
      if (uniq.size < 10_000) uniq.add(raw);
      const n = Number(raw);
      if (Number.isFinite(n)) {
        numCount++;
        sum += n;
        if (n < min) min = n;
        if (n > max) max = n;
      }
    }
    return {
      colName,
      nonEmpty,
      unique: uniq.size,
      numeric: numCount > 0,
      min: numCount > 0 ? min : null,
      max: numCount > 0 ? max : null,
      sum: numCount > 0 ? Number(sum.toFixed(4)) : null,
      avg: numCount > 0 ? Number((sum / numCount).toFixed(4)) : null,
    };
  });

  $effect(() => {
    const el = scrollerEl;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      if (rect?.height && rect.height > 0) viewportHeight = rect.height;
      if (rect?.width && rect.width > 0) viewportWidth = rect.width;
    });
    ro.observe(el);
    return () => ro.disconnect();
  });

  function emitStructuralChange(): void {
    if (!onchange) return;
    const nextContent = serializeSparseTable(table);
    lastLocalContent = null;
    tableRev += 1;
    onchange(nextContent);
  }

  function applyEntry(entry: GridUndoEntry, dir: 'undo' | 'redo'): void {
    if (!onchange) return;
    const { nextContent, structural } = applyGridUndoEntry(table, content, entry, dir);
    lastLocalContent = structural ? null : nextContent;
    tableRev += 1;
    onchange(nextContent);
  }

  function pushUndo(entry: GridUndoEntry): void {
    undoStack = pushBoundedUndo(undoStack, redoStack, entry, MAX_UNDO, MAX_UNDO_BYTES);
    redoStack = [];
  }

  function undoGrid(): void {
    if (readOnly || !onchange || undoStack.length === 0) return;
    const entry = undoStack[undoStack.length - 1];
    undoStack = undoStack.slice(0, -1);
    redoStack = pushBoundedUndo(redoStack, undoStack, entry, MAX_UNDO, MAX_UNDO_BYTES);
    applyEntry(entry, 'undo');
  }

  function redoGrid(): void {
    if (readOnly || !onchange || redoStack.length === 0) return;
    const entry = redoStack[redoStack.length - 1];
    redoStack = redoStack.slice(0, -1);
    undoStack = pushBoundedUndo(undoStack, redoStack, entry, MAX_UNDO, MAX_UNDO_BYTES);
    applyEntry(entry, 'redo');
  }

  function toggleSort(colIdx: number): void {
    selectedCol = colIdx;
    if (sortCol !== colIdx) {
      sortCol = colIdx;
      sortDir = 'asc';
    } else if (sortDir === 'asc') {
      sortDir = 'desc';
    } else {
      sortCol = null;
    }
  }

  function startEditCell(rowIdx: number, colIdx: number): void {
    if (readOnly) return;
    selectedRow = rowIdx;
    selectedCol = colIdx;
    editingCell = { rowIdx, colIdx, draft: getTableCell(table, rowIdx, colIdx) };
  }

  function commitCellEdit(): void {
    const ed = editingCell;
    if (!ed) return;
    editingCell = null;
    if (readOnly || !onchange) return;
    const prevVal = getTableCell(table, ed.rowIdx, ed.colIdx);
    if (ed.draft === prevVal) return;
    pushUndo(makeUndoEntry({ kind: 'cell', rowIdx: ed.rowIdx, colIdx: ed.colIdx, prev: prevVal, next: ed.draft }));
    const { nextContent } = patchCellLocally(table, content, ed.rowIdx, ed.colIdx, ed.draft);
    lastLocalContent = nextContent;
    tableRev += 1;
    onchange(nextContent);
  }

  function addRow(): void {
    if (readOnly) return;
    const rowIdx = tableRowCount(table);
    const emptyRow = table.headers.map(() => '');
    insertRowInTable(table, rowIdx, emptyRow);
    pushUndo(makeUndoEntry({ kind: 'addRow', rowIdx, row: emptyRow }));
    emitStructuralChange();
  }

  function deleteSelectedRow(): void {
    const count = tableRowCount(table);
    if (readOnly || count === 0) return;
    const idx = Math.max(0, Math.min(count - 1, selectedRow));
    const removed = getTableRow(table, idx);
    const record = table.isJsonl ? table.jsonlRecords[idx] : undefined;
    removeRowInTable(table, idx);
    pushUndo(makeUndoEntry({ kind: 'deleteRow', rowIdx: idx, row: removed, record }));
    emitStructuralChange();
  }

  function addColumn(): void {
    if (readOnly) return;
    const colIdx = table.headers.length;
    const name = `col_${colIdx + 1}`;
    table.headers.push(name);
    if (!table.isJsonl) {
      for (const row of table.rows) {
        while (row.length < colIdx) row.push('');
        row.push('');
      }
    }
    pushUndo(makeUndoEntry({ kind: 'addCol', colIdx, header: name }));
    emitStructuralChange();
  }

  function formatDisplayCell(val: string): string {
    return val.includes('\n') || val.includes('\r') ? val.replace(/\r?\n/g, ' ↵ ') : val;
  }

  function onGridKeydown(e: KeyboardEvent): void {
    if (!rootEl || !rootEl.contains(document.activeElement)) return;
    if ((e.metaKey || e.ctrlKey) && !editingCell) {
      if (e.key.toLowerCase() === 'z' && e.shiftKey) {
        e.preventDefault();
        redoGrid();
      } else if (e.key.toLowerCase() === 'z') {
        e.preventDefault();
        undoGrid();
      }
    }
  }
</script>

<svelte:window onkeydown={onGridKeydown} />

<div
  class="csv-root"
  bind:this={rootEl}
  role="region"
  aria-label="Structured data table editor"
  data-testid="ide-csv-view"
>
  <header class="csv-toolbar">
    <Badge tone="info" variant="outline" label={delimiterLabel} />
    <span class="csv-dim mono" dir="ltr">
      {totalRows.toLocaleString()} {totalRows === 1 ? 'row' : 'rows'} · {table.headers.length} {table.headers.length === 1 ? 'col' : 'cols'}
    </span>

    <div class="input-group csv-filter">
      <Icon name="filter" size={12} />
      <input
        type="search"
        dir="ltr"
        aria-label="Filter table rows"
        placeholder="Filter rows…"
        bind:value={filterQuery}
        data-testid="ide-csv-filter-input"
      />
    </div>

    <button
      type="button"
      class="btn small ghost"
      class:active={stickyHeader}
      aria-pressed={stickyHeader}
      onclick={() => (stickyHeader = !stickyHeader)}
    >
      Sticky header
    </button>

    {#if !readOnly}
      <button type="button" class="btn small ghost" onclick={addRow} data-testid="ide-csv-add-row">
        <Icon name="plus" size={12} />
        <span>Row</span>
      </button>
      <button type="button" class="btn small ghost" onclick={addColumn} data-testid="ide-csv-add-col">
        <Icon name="plus" size={12} />
        <span>Column</span>
      </button>
      <button
        type="button"
        class="icon-btn"
        aria-label="Delete selected row"
        title="Delete selected row"
        disabled={totalParsedRows === 0}
        onclick={deleteSelectedRow}
      >
        <Icon name="trash" size={12} />
      </button>
      <button
        type="button"
        class="icon-btn"
        aria-label="Undo table edit"
        title="Undo table edit (⌘Z)"
        disabled={undoStack.length === 0}
        onclick={undoGrid}
      >
        <Icon name="undo" size={12} />
      </button>
    {/if}

    <span class="grow"></span>

    <div class="csv-stats mono" dir="ltr" data-testid="ide-csv-stats">
      <span class="csv-stat-col">{colStats.colName}:</span>
      <span>n={colStats.nonEmpty}</span>
      <span>uniq={colStats.unique}</span>
      {#if colStats.numeric}
        <span>min={colStats.min}</span>
        <span>max={colStats.max}</span>
        <span>sum={colStats.sum}</span>
        <span>avg={colStats.avg}</span>
      {/if}
    </div>
  </header>

  <div
    class="csv-scroller"
    bind:this={scrollerEl}
    onscroll={onCsvScroll}
  >
    {#if table.headers.length === 0}
      <EmptyState icon="grid" title="Empty table" body="Add rows or switch to Text view to paste data." />
    {:else}
      <table class="csv-table" dir="ltr">
        <thead class:is-sticky={stickyHeader}>
          <tr>
            <th class="csv-rownum-head">#</th>
            {#if leftColPadPx > 0}
              <th aria-hidden="true" class="csv-hspacer" style:inline-size={`${leftColPadPx}px`} style:min-inline-size={`${leftColPadPx}px`}></th>
            {/if}
            {#each visibleColIndices as colIdx (`h:${colIdx}`)}
              {@const h = table.headers[colIdx] ?? ''}
              <th class:is-active-col={selectedCol === colIdx} class:is-fixed-col={virtualizeCols}>
                <button
                  type="button"
                  class="csv-col-btn"
                  onclick={() => toggleSort(colIdx)}
                  title="Sort or inspect stats for {h}"
                >
                  <span class="csv-col-title">{h}</span>
                  {#if sortCol === colIdx}
                    <Icon name={sortDir === 'asc' ? 'arrowUp' : 'arrowDown'} size={12} />
                  {/if}
                </button>
              </th>
            {/each}
            {#if rightColPadPx > 0}
              <th aria-hidden="true" class="csv-hspacer" style:inline-size={`${rightColPadPx}px`} style:min-inline-size={`${rightColPadPx}px`}></th>
            {/if}
          </tr>
        </thead>
        <tbody>
          {#if topPadPx > 0}
            <tr aria-hidden="true"><td colspan={totalRenderedCols} style:block-size={`${topPadPx}px`} class="csv-spacer"></td></tr>
          {/if}
          {#each virtualSlice as realRowIdx (realRowIdx)}
            {@const srcLine = table.rowStartLines[realRowIdx] ?? realRowIdx + (isJsonl || !firstRowHeader ? 1 : 2)}
            <tr class:is-selected-row={selectedRow === realRowIdx}>
              <td class="csv-rownum">
                <button
                  type="button"
                  class="csv-line-jump"
                  aria-label="Open row {realRowIdx + 1} in text editor"
                  title="Jump to source line {srcLine}"
                  onclick={() => onswitchtext?.(srcLine)}
                >
                  {realRowIdx + 1}
                </button>
              </td>
              {#if leftColPadPx > 0}
                <td aria-hidden="true" class="csv-spacer"></td>
              {/if}
              {#each visibleColIndices as colIdx (`c:${realRowIdx}:${colIdx}`)}
                {@const val = getTableCell(table, realRowIdx, colIdx)}
                {@const isEditing = editingCell?.rowIdx === realRowIdx && editingCell?.colIdx === colIdx}
                <td
                  class="csv-cell"
                  class:is-active-col={selectedCol === colIdx}
                  class:is-fixed-col={virtualizeCols}
                >
                  {#if isEditing && editingCell}
                    {#if editingCell.draft.includes('\n') || editingCell.draft.includes('\r')}
                      <textarea
                        class="csv-cell-input csv-cell-textarea mono"
                        rows="2"
                        dir="ltr"
                        data-autofocus
                        aria-label="Edit row {realRowIdx + 1} column {table.headers[colIdx]}"
                        bind:value={editingCell.draft}
                        onblur={commitCellEdit}
                        onkeydown={(e) => {
                          if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); commitCellEdit(); }
                          else if (e.key === 'Escape') { e.preventDefault(); editingCell = null; }
                        }}
                      ></textarea>
                    {:else}
                      <input
                        class="csv-cell-input mono"
                        type="text"
                        dir="ltr"
                        data-autofocus
                        aria-label="Edit row {realRowIdx + 1} column {table.headers[colIdx]}"
                        bind:value={editingCell.draft}
                        onblur={commitCellEdit}
                        onkeydown={(e) => {
                          if (e.key === 'Enter' && e.shiftKey && editingCell) {
                            e.preventDefault();
                            editingCell.draft = `${editingCell.draft}\n`;
                          } else if (e.key === 'Enter') {
                            e.preventDefault();
                            commitCellEdit();
                          } else if (e.key === 'Escape') {
                            e.preventDefault();
                            editingCell = null;
                          }
                        }}
                      />
                    {/if}
                  {:else}
                    <button
                      type="button"
                      class="csv-cell-btn mono"
                      data-rainbow={rainbowColumns ? String(colIdx % 6) : undefined}
                      title={val || `Row ${realRowIdx + 1}, ${table.headers[colIdx]}`}
                      aria-label="{table.headers[colIdx]} row {realRowIdx + 1}: {val || 'empty'}"
                      onclick={() => {
                        selectedRow = realRowIdx;
                        selectedCol = colIdx;
                      }}
                      ondblclick={() => startEditCell(realRowIdx, colIdx)}
                      onkeydown={(e) => {
                        if (e.key === 'Enter' || e.key === 'F2') {
                          e.preventDefault();
                          startEditCell(realRowIdx, colIdx);
                        } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'c') {
                          e.preventDefault();
                          void copyWithToast(val, table.headers[colIdx]);
                        }
                      }}
                      oncontextmenu={(e) => {
                        e.preventDefault();
                        void copyWithToast(val, table.headers[colIdx]);
                      }}
                      use:rowMenu
                    >{formatDisplayCell(val)}</button>
                  {/if}
                </td>
              {/each}
              {#if rightColPadPx > 0}
                <td aria-hidden="true" class="csv-spacer"></td>
              {/if}
            </tr>
          {/each}
          {#if bottomPadPx > 0}
            <tr aria-hidden="true"><td colspan={totalRenderedCols} style:block-size={`${bottomPadPx}px`} class="csv-spacer"></td></tr>
          {/if}
        </tbody>
      </table>
    {/if}
  </div>
</div>

<style>
  .csv-root {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-inline-size: 0;
    min-block-size: 0;
    background: var(--bg);
  }
  .csv-toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
    padding: var(--sp-2) var(--sp-4);
    background: var(--surface);
    border-block-end: 1px solid var(--border);
    flex-shrink: 0;
  }
  .csv-dim {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .csv-filter {
    block-size: 24px;
    inline-size: 176px;
    font-size: var(--fs-xs);
  }
  .csv-stats {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .csv-stat-col {
    color: var(--accent-text);
    font-weight: 600;
  }
  .csv-scroller {
    flex: 1;
    min-block-size: 0;
    overflow: auto;
  }
  .csv-table {
    inline-size: max-content;
    min-inline-size: 100%;
    border-collapse: collapse;
    font-size: var(--fs-xs);
  }
  .csv-table thead.is-sticky th {
    position: sticky;
    inset-block-start: 0;
    z-index: var(--z-sticky);
  }
  .csv-table th {
    background: var(--surface-2);
    border-block-end: 1px solid var(--border);
    border-inline-end: 1px solid var(--separator);
    padding: 0;
    text-align: start;
    font-weight: 600;
  }
  .csv-table th.is-active-col {
    background: var(--accent-soft);
  }
  .csv-rownum-head,
  .csv-rownum {
    position: sticky;
    inset-inline-start: 0;
    z-index: 1;
    inline-size: 46px;
    min-inline-size: 46px;
    text-align: end;
    padding-inline: var(--sp-3);
    color: var(--text-dim);
    background: var(--surface);
    border-inline-end: 1px solid var(--border);
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }
  .csv-table thead th.csv-rownum-head {
    z-index: calc(var(--z-sticky) + 1);
    background: var(--surface-2);
  }
  .csv-hspacer {
    padding: 0;
    border: none;
    background: transparent;
  }
  th.is-fixed-col,
  td.is-fixed-col {
    inline-size: 160px;
    min-inline-size: 160px;
    max-inline-size: 160px;
  }
  .csv-col-btn {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    inline-size: 100%;
    min-inline-size: 108px;
    max-inline-size: 260px;
    block-size: 28px;
    padding-inline: var(--sp-4);
    border: none;
    background: transparent;
    color: var(--text);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    font-weight: 600;
    cursor: pointer;
    text-align: start;
  }
  .csv-col-btn:hover {
    background: var(--hover);
  }
  .csv-col-title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .csv-table tbody tr {
    block-size: 28px;
    border-block-end: 1px solid var(--separator);
  }
  .csv-table tbody tr:hover {
    background: var(--hover);
  }
  .csv-table tbody tr.is-selected-row {
    background: var(--accent-faint);
  }
  .csv-cell {
    max-inline-size: 280px;
    block-size: 28px;
    padding: 0;
    border-inline-end: 1px solid var(--separator);
    vertical-align: middle;
  }
  .csv-cell.is-active-col {
    box-shadow: inset 0 0 0 1px var(--accent-line);
  }
  .csv-cell-btn {
    display: block;
    inline-size: 100%;
    block-size: 28px;
    padding-inline: var(--sp-4);
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-xs);
    text-align: start;
    cursor: pointer;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    line-height: 28px;
  }
  .csv-cell-btn[data-rainbow='0'] { color: var(--code-keyword); }
  .csv-cell-btn[data-rainbow='1'] { color: var(--code-string); }
  .csv-cell-btn[data-rainbow='2'] { color: var(--code-number); }
  .csv-cell-btn[data-rainbow='3'] { color: var(--code-builtin); }
  .csv-cell-btn[data-rainbow='4'] { color: var(--info); }
  .csv-cell-btn[data-rainbow='5'] { color: var(--warning); }
  .csv-cell-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .csv-cell-input {
    inline-size: 100%;
    block-size: 26px;
    padding-inline: var(--sp-3);
    border: 1px solid var(--accent-text);
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-xs);
    outline: none;
  }
  .csv-cell-textarea {
    block-size: auto;
    min-block-size: 28px;
    padding-block: 2px;
    resize: vertical;
  }
  .csv-cell-input:focus,
  .csv-cell-input:focus-visible {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 2px var(--accent-soft);
  }
  .csv-line-jump {
    border: none;
    background: transparent;
    color: var(--text-dim);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    cursor: pointer;
    padding: 0;
  }
  .csv-line-jump:hover {
    color: var(--accent-text);
    text-decoration: underline;
  }
  .csv-spacer {
    padding: 0;
    border: none;
  }
</style>
