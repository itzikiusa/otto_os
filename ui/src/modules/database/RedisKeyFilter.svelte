<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Inline prefix-filter for a Redis keyspace node. Typing a prefix + Enter
  // re-scans the keyspace with `MATCH <prefix>*` (bounded server-side) so huge
  // databases load a narrow, responsive set instead of every key.
  import Icon from '../../lib/components/Icon.svelte';
  import { database } from '../../lib/stores/database.svelte';
  import type { SchemaNode } from '../../lib/api/types';

  let { node, depth }: { node: SchemaNode; depth: number } = $props();

  // Local edit buffer for the filter input. Seeded from the node's current
  // filter and re-synced whenever the node (or its stored filter) changes, so a
  // reused component never shows a stale prefix.
  let draft = $state('');
  const active = $derived(database.nodeFilter(node.id));
  $effect(() => {
    draft = active;
  });

  function apply(): void {
    void database.applyNodeFilter(node, draft);
  }
  function clear(): void {
    draft = '';
    void database.applyNodeFilter(node, '');
  }
</script>

<!-- role=group: a non-treeitem row the schema tree owns (aria-required-children). -->
<div class="kf" role="group" aria-label="Key filter" style="padding-inline-start: {(depth + 1) * 13 + 4}px">
  <div class="side-search">
  <Icon name="search" size={14} />
  <input dir="auto" aria-label="Filter keys by prefix"
    class="kf-input"
    placeholder="filter by prefix…"
    bind:value={draft}
    onkeydown={(e) => {
      if (e.key === 'Enter' && !isImeComposing(e)) apply();
      else if (e.key === 'Escape') clear();
    }}
    onblur={apply}
  />
  {#if active}
    <button class="icon-btn" title="Clear filter" aria-label="Clear filter" onclick={clear}>
      <Icon name="x" size={12} />
    </button>
  {/if}
  </div>
</div>

<style>
  /* An inline row of the schema tree, indented to its key's level: the shared quiet field (app.css .side-search). */
  .kf {
    padding-block: 2px;
    padding-inline-end: 6px;
  }
</style>
