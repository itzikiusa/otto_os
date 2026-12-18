<script lang="ts">
  // CSV / TSV as a read-only table (sticky header, first 120 rows) and JSON
  // Lines as one JSON tree per line — the rendered half of Split for tabular
  // files. The IDE's editable grid (IdeCsvView) stays its full Preview.
  import JsonTree from '../JsonTree.svelte';
  import { ListWindow } from '../../listWindow.svelte';
  import { parseDelimitedTable } from '../../render/previewText';
  import { safeJsonParseResult } from '../../safeJson';
  import PreviewNotice from './PreviewNotice.svelte';

  interface Props {
    content: string;
    kind: 'csv' | 'tsv' | 'jsonl';
  }
  let { content, kind }: Props = $props();

  const JSONL_MAX = 200;
  const COL_WINDOW = 40;
  let colOffset = $state(0);
  const table = $derived(kind === 'jsonl' ? null : parseDelimitedTable(content, kind === 'tsv' ? '\t' : ','));
  const rowLw = new ListWindow('tbody tr:not(.tw-spacer)', { min: 48, overscan: 12, rowH: 29 });
  const rowWin = $derived(rowLw.range(table?.rows.length ?? 0));
  const colTotal = $derived(table?.headers.length ?? 0);
  const colStart = $derived(colTotal > COL_WINDOW ? Math.min(colOffset, Math.max(0, colTotal - COL_WINDOW)) : 0);
  const colEnd = $derived(Math.min(colTotal, colStart + COL_WINDOW));
  const colIndices = $derived(Array.from({ length: Math.max(0, colEnd - colStart) }, (_, i) => colStart + i));
  $effect(() => {
    void content;
    void kind;
    if (colOffset >= colTotal) colOffset = 0;
  });
  const jsonl = $derived.by(() => {
    if (kind !== 'jsonl') return null;
    const values: unknown[] = [];
    const lines = content.split(/\r?\n/);
    for (let i = 0; i < lines.length && values.length < JSONL_MAX; i++) {
      if (!lines[i].trim()) continue;
      const parsed = safeJsonParseResult<unknown>(lines[i]);
      if (!parsed.ok) {
        return { values, error: { line: i + 1, message: parsed.error instanceof SyntaxError ? parsed.error.message : 'Invalid JSON' } };
      }
      values.push(parsed.value);
    }
    return { values, error: null };
  });
</script>

{#if jsonl}
  {#if jsonl.error}
    <PreviewNotice title="Invalid JSON line" message={jsonl.error.message} line={jsonl.error.line} />
  {/if}
  <div class="fp-jsonl">
    {#each jsonl.values as v, i (i)}
      <div class="fp-jsonl-row"><span class="fp-jsonl-n">{i + 1}</span><JsonTree value={v} /></div>
    {/each}
  </div>
{:else if table && table.headers.length === 0}
  <p class="fp-table-empty">Empty table — nothing to show yet.</p>
{:else if table}
  {#if colTotal > COL_WINDOW}
    <div class="fp-col-bar" role="region" aria-label="Table column range">
      <span>Columns {colStart + 1}–{colEnd} of {colTotal}</span>
      <div class="fp-col-nav">
        <button type="button" class="btn small ghost" disabled={colStart === 0} onclick={() => (colOffset = 0)}>First</button>
        <button type="button" class="btn small ghost" disabled={colStart === 0} onclick={() => (colOffset = Math.max(0, colStart - COL_WINDOW))}>Prev</button>
        <button type="button" class="btn small ghost" disabled={colEnd >= colTotal} onclick={() => (colOffset = Math.min(colTotal - COL_WINDOW, colStart + COL_WINDOW))}>Next</button>
        <button type="button" class="btn small ghost" disabled={colEnd >= colTotal} onclick={() => (colOffset = Math.max(0, colTotal - COL_WINDOW))}>Last</button>
      </div>
    </div>
  {/if}
  <div class="fp-table-wrap">
    <table class="fp-table" {@attach rowLw.attach}>
      <thead>
        <tr>
          {#each colIndices as idx (idx)}
            <th>{table.headers[idx]}</th>
          {/each}
        </tr>
      </thead>
      <tbody>
        {#if rowWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan={colIndices.length} style:height="{rowWin.top}px"></td></tr>{/if}
        {#each table.rows.slice(rowWin.start, rowWin.end) as row, j (rowWin.start + j)}
          <tr>
            {#each colIndices as cIdx (cIdx)}
              <td>{row[cIdx] ?? ''}</td>
            {/each}
          </tr>
        {/each}
        {#if rowWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan={colIndices.length} style:height="{rowWin.bottom}px"></td></tr>{/if}
      </tbody>
    </table>
  </div>
{/if}

<style>
  .fp-col-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 4px 10px;
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .fp-col-nav {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .fp-table-wrap {
    overflow: auto;
    flex: 1;
    min-block-size: 0;
  }
  .fp-table {
    inline-size: 100%;
    border-collapse: collapse;
    font-size: var(--fs-xs);
  }
  .fp-table th,
  .fp-table td {
    padding: 6px 8px;
    border-block-end: 1px solid var(--border);
    text-align: start;
    white-space: nowrap;
  }
  .tw-spacer td {
    padding: 0;
    border: 0;
  }
  .fp-table th {
    position: sticky;
    inset-block-start: 0;
    background: var(--surface-2);
    font-weight: 600;
    color: var(--text);
  }
  .fp-table-empty {
    margin: 0;
    padding: 12px;
    color: var(--text-dim);
    font-size: var(--fs-m);
  }
  .fp-jsonl {
    padding: 8px 12px;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .fp-jsonl-row {
    display: flex;
    gap: 8px;
    padding-block: 2px;
    border-block-end: 1px solid var(--border);
    overflow-x: auto;
  }
  .fp-jsonl-n {
    color: var(--text-dim);
    flex-shrink: 0;
  }
</style>
