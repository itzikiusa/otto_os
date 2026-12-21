<script lang="ts">
  import Modal from '../../lib/components/Modal.svelte';
  import type { QueryResult } from '../../lib/api/types';
  import { fieldTypes } from './grid-inspection';
  let { result, onclose }: { result: QueryResult; onclose: () => void } = $props();
  const fields = $derived(fieldTypes(result));
</script>
<Modal title="Field types on this page" width={600} {onclose}>
  <p>Sample of {result.rows.length} documents. Flattened rows can’t distinguish missing fields from nulls.</p>
  {#each fields as field, i (i)}
    <div><code>{field.name}</code><span>{field.summary}</span></div>
  {/each}
</Modal>
<style>
  div { display: flex; flex-wrap: wrap; justify-content: space-between; gap: 8px; padding-block: 8px; border-block-end: 1px solid var(--border); overflow-wrap: anywhere; }
  span { color: var(--text-dim); font-variant-numeric: tabular-nums; }
</style>
