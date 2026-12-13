<script module lang="ts">
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import type { EditFlow } from './EditFlow.svelte';

  function supportsOmission(flow: EditFlow): boolean {
    return flow.engine === 'mysql' || flow.engine === 'postgres' || flow.engine === 'clickhouse';
  }

  /** Row, export and selection menus share the same choices and row scope. */
  export function insertItems(flow: EditFlow, disabled: boolean, rows: number[], label: string): MenuItem[] {
    const items: MenuItem[] = [
      { label, icon: 'file', disabled, action: () => flow.copyRowsAsInsert(rows) },
    ];
    if (supportsOmission(flow)) items.push({
      label: 'INSERT without NULLs',
      title: 'Omit NULL columns in each row so database defaults can apply. Opens a new tab.',
      icon: 'file', disabled,
      action: () => flow.copyRowsAsInsert(rows, { omitNulls: true }),
    });
    return items;
  }
</script>

<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';

  let { flow, disabled }: { flow: EditFlow; disabled: boolean } = $props();
</script>

<span class="insert-actions">
  <button
    class="sel-gen"
    {disabled}
    onclick={() => flow.copyRowsAsInsert(flow.selectedIndices())}
    title={flow.engine === 'mongodb'
      ? 'Open the selected rows as an insertMany(…) in a new tab (not run)'
      : 'Open the selected rows as INSERT statements in a new tab (not run)'}
  >
    <Icon name="file" size={12} />Copy as INSERT
  </button>
  {#if supportsOmission(flow)}
    <button class="sel-gen insert-options" aria-label="INSERT options" title="INSERT options"
      aria-haspopup="menu" {disabled}
      onclick={(e) => ctxMenu.show(e, insertItems(flow, disabled, flow.selectedIndices(), 'Copy as INSERT'))}>
      <Icon name="chevronDown" size={12} />
    </button>
  {/if}
</span>

<style>
  .insert-actions {
    display: inline-flex;
    gap: 2px;
  }
  .insert-options {
    padding-inline: 6px;
  }
</style>
