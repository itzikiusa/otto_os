<script lang="ts">
  import Modal from '../../lib/components/Modal.svelte';
  import { comparePages } from './result-comparison';
  import type { QueryResult } from '../../lib/api/types';
  let { source, current, onclose }: { source: QueryResult; current: QueryResult; onclose: () => void } = $props();
  const columns = $derived([...new Set(source.columns.map(c => c.name).filter(name => current.columns.some(c => c.name === name)))]);
  let keys = $state<string[]>([]);
  let error = $state('');
  let summary = $state.raw<ReturnType<typeof comparePages> | null>(null);
  function compare() {
    error = '';
    summary = null;
    try { summary = comparePages(source,current,keys); }
    catch (e) { error = (e as Error).message; }
  }
</script>
<Modal title="Compare loaded pages by key" width={800} {onclose}>
  <p>Match {source.rows.length} source rows to {current.rows.length} current rows. Pick columns that together identify one row.</p>
  <fieldset onchange={() => { summary = null; error = ''; }}>
    <legend>Key columns</legend>
    {#each columns as name (name)}<label><input type="checkbox" value={name} bind:group={keys} /> {name}</label>
    {:else}No common column names.{/each}
  </fieldset>
  <button class="btn small primary" onclick={compare} disabled={!keys.length}>Compare</button>
  <p role="alert">{error}</p>
  <p role="status">{summary ? summary.count + ' differences' + (summary.count > 200 ? ' · first 200 shown' : '') : ''}</p>
  {#if summary?.count}
    <div><table>
      <thead><tr><th>Key</th><th>Field</th><th>Source</th><th>Current</th></tr></thead>
      <tbody>{#each summary.differences as diff,i (i)}
        <tr><td>{diff.key}</td><td>{diff.field}</td><td>{diff.before}</td><td>{diff.after}</td></tr>
      {/each}</tbody>
    </table></div>
  {/if}
</Modal>
<style>
  label { display: inline-flex; gap: 4px; align-items: center; margin-inline-end: 12px; padding-block: 4px; overflow-wrap: anywhere; }
  fieldset { margin-block-end: 12px; min-inline-size: 0; max-height: 22dvh; overflow: auto; border: 1px solid var(--border); }
  div { max-height: 42dvh; overflow: auto; }
  table { width: 100%; border-collapse: collapse; font-size: var(--fs-s); table-layout: fixed; }
  th, td { text-align: start; padding: 6px; border-block-end: 1px solid var(--border); overflow-wrap: anywhere; }
  p[role="alert"] { color: var(--danger); }
</style>
