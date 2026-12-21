<script module lang="ts">
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  // Retain only structural fields until cleared or the access context changes.
  let pin = $state.raw<{ scope:string; name:string; fields:Map<string,string> } | null>(null);
  resourceAccess.subscribe(change => { if (change.type === 'reset') pin = null; });
</script>
<script lang="ts">
  import { database } from '../../lib/stores/database.svelte';
  import type { ObjectDetail } from '../../lib/api/types';
  import { metadata, metadataDiff, filterIndexes } from './metadata-inspection';
  import { compareScope } from './comparePin.svelte';
  let { detail }: {detail:ObjectDetail} = $props();
  const scope = $derived(compareScope());
  const source = $derived(pin?.scope === scope ? pin : null);
  const name = $derived([database.selectedConn?.name,database.selectedConn?.environment,database.selectedObjectPath].join(' · '));
  const differences = $derived(source ? metadataDiff(source.fields,metadata(detail)) : []);
  let field = $state('');
  const matches = $derived(filterIndexes(detail,field));
</script>
<details>
  <summary>Compare schema and inspect filter indexes</summary>
  {#if source}
    <p>Source · {source.name}</p>
    <p>Current · {name}</p>
    <button class="btn small" onclick={() => (pin = null)}>Clear source</button>
    {#if source.name === name}
      <p>Open a second table on another connection to compare its metadata.</p>
    {:else}
      <p>{differences.length} differences in reported metadata</p>
      {#each differences as d (d.field)}
        <p><strong>{d.field}</strong> · <code>{d.before}</code> → <code>{d.after}</code></p>
      {/each}
    {/if}
  {:else}
    <button class="btn small" onclick={() => (pin = {scope, name, fields:metadata(detail)})}>Pin schema for comparison</button>
  {/if}
  <label>Filter column
    <select class="input" bind:value={field}>
      <option value="">Choose a column</option>
      {#each detail.columns as col (col.name)}<option value={col.name}>{col.name}</option>{/each}
    </select>
  </label>
  {#if field}
    {#if matches.length}<p>{matches.join(', ')} start with this column and may support equality filters. Check EXPLAIN to confirm the optimizer’s choice.</p>
    {:else}<p>No reported index starts with this column.</p>{/if}
  {/if}
</details>
<style>
  details { font-size: var(--fs-s); padding: 8px; overflow-wrap: anywhere; }
  summary { cursor: pointer; color: var(--accent-text); padding-block: 4px; }
  label { display: flex; align-items: center; gap: 8px; margin-block-start: 12px; }
  select { min-width: 0; flex: 1; }
</style>
