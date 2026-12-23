<script lang="ts">
  // The routes of a repository: what goes in and out, where each was read and
  // how sure Otto is. Long lists are windowed over the enclosing scroller.
  import Icon from '../../../lib/components/Icon.svelte';
  import WindowedRows from '../../../lib/components/WindowedRows.svelte';
  import MethodTag from '../MethodTag.svelte';
  import type { RepoOpRow } from '../../../lib/api/types';
  import { router } from '../../../lib/router.svelte';
  import RepoPlace from './RepoPlace.svelte';
  import { routeText, shapes, stateWords } from './repoModel';

  interface Props { rows: readonly RepoOpRow[]; root: string }
  let { rows, root }: Props = $props();
</script>

<div class="table" role="table" aria-label="Requests" aria-rowcount={rows.length + 1}>
  <div class="cells head" role="row">
    <span role="columnheader">Request</span>
    <span role="columnheader">Body and response</span>
    <span role="columnheader">Read from</span>
    <span role="columnheader">State</span>
  </div>
  <WindowedRows items={rows} keyOf={(r) => r.key} rowSel=".op" min={80} rowH={36}>
    {#snippet render(row)}
      {@const words = stateWords(row)}
      <div class="cells op" role="row">
        <span class="req" role="cell">
          <MethodTag method={row.method} fixed plain />
          {#if row.request_id}
            <button type="button" class="open mono ellipsis" dir="ltr" title="Open {row.name}" onclick={() => router.go(`api/${row.request_id}`)}>{routeText(row)}</button>
          {:else}
            <span class="mono ellipsis" dir="ltr" title={row.name}>{routeText(row)}</span>
          {/if}
        </span>
        <span class="ellipsis dim-cell" role="cell" title={shapes(row)}>{shapes(row)}</span>
        <span class="from" role="cell">
          {#if row.file}<RepoPlace {root} file={row.file} line={row.line} />{:else}<span class="dim-cell">—</span>{/if}
        </span>
        <span class="state {words.tone}" role="cell">
          <Icon name={words.tone === 'ok' ? 'check' : 'warning'} size={12} />
          <span class="ellipsis" title={words.label}>{words.label}</span>
        </span>
      </div>
    {/snippet}
  </WindowedRows>
</div>

<style>
  /* The box around the table draws the last line. */
  .table { container: repo-table / inline-size; margin-block-end: -1px; font-size: var(--fs-s); }
  .cells {
    display: grid;
    grid-template-columns: minmax(0, 2.4fr) minmax(0, 1.4fr) minmax(0, 1.2fr) minmax(0, 1.4fr);
    gap: 12px;
    align-items: center;
    min-block-size: 36px;
    padding-inline: 12px;
    border-block-end: 1px solid var(--separator);
  }
  .head { min-block-size: 32px; background: var(--surface-2); font-weight: 500; color: var(--text-dim); }
  .req, .state { display: flex; align-items: center; gap: 8px; min-inline-size: 0; }
  .from { min-inline-size: 0; display: flex; }
  .open { padding: 0; border: 0; background: none; color: var(--text); text-align: start; cursor: pointer; font-size: var(--fs-s); }
  .open:hover { color: var(--accent-text); text-decoration: underline; }
  .dim-cell { color: var(--text-dim); }
  .state { gap: 6px; }
  .state.ok :global(svg) { color: var(--success); flex-shrink: 0; }
  .state.warn :global(svg) { color: var(--warning); flex-shrink: 0; }
  @container repo-table (max-width: 560px) {
    .head { display: none; }
    .cells { grid-template-columns: minmax(0, 1fr) auto; gap: 2px 12px; padding-block: 8px; }
    .op > :nth-child(2) { display: none; }
    .op > .state { grid-column: 1 / -1; }
  }
  @media (max-width: 640px), (pointer: coarse) { .open { min-block-size: var(--hit-min); } }
</style>
