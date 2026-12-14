<script lang="ts">
  import type { SecurityScanSummary } from '../../../lib/api/types';
  import { reportHistory } from './securityReportHistory';

  let { completed, scan, isTruncated, when }: {
    completed: SecurityScanSummary[]; scan?: SecurityScanSummary;
    isTruncated: boolean; when: (date: string) => string;
  } = $props();
  const history = $derived(scan?.status === 'completed' && completed.length > 1
    ? reportHistory(completed, scan, isTruncated) : null);
</script>

{#if history}
  <details class="sec-trend"><summary>Finding trend</summary>
    {#if history.reason}
      <p class="sec-muted">No comparable history. {history.reason}</p>
    {:else}
      {@const [current, previous] = history.rows}
      {@const change = current.count - previous.count}
      {@const maximum = Math.max(1, ...history.rows.map(row => row.count))}
      {@const delta = change ? `${Math.abs(change)} ${change > 0 ? 'more' : 'fewer'}` : 'Same number of'}
      <p>{delta} reported {Math.abs(change) === 1 ? 'finding' : 'findings'} compared with {when(previous.created_at)}.</p>
      <ul aria-label="Reported findings through the selected scan">
        {#each [...history.rows].reverse() as row (row.id)}
          <li><span>{when(row.created_at)}{row.id === current.id ? ' · Selected' : ''}</span>
            <meter value={row.count} min="0" max={maximum} aria-label={`${row.count} findings`}></meter>
            <span>{row.count}</span></li>
        {/each}
      </ul>
      <p class="sec-muted">Same recorded repositories and scanner names. Versions and check settings may differ.
        Counts alone can’t confirm fixes.
        {#if history.omitted}
          Omitted {history.omitted} {history.omitted === 1 ? 'report' : 'reports'} with different or incomplete scope.
        {/if}
      </p>
    {/if}
  </details>
{/if}
<style>
  .sec-muted { color: var(--text-dim); }
  .sec-trend { border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); padding: var(--sp-5); font-size: var(--fs-s); }
  summary { cursor: pointer; }
  p { margin: 0; margin-block-start: var(--sp-4); }
  .sec-trend ul { list-style: none; margin: 0; margin-block-start: var(--sp-4); padding: 0; }
  .sec-trend li { display: grid; grid-template-columns: minmax(0, 2fr) minmax(50px, 3fr) auto; align-items: center; gap: var(--sp-4); padding-block: var(--sp-2); font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  .sec-trend meter { inline-size: 100%; }
</style>
