<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import { INT_FMT } from '../../lib/dateFmt';

  let { hiddenUntracked, virtualAll }: { hiddenUntracked: number; virtualAll: boolean } = $props();
</script>

{#if hiddenUntracked > 0}
  <p class="wp-untracked-cap" role="note">
    <Icon name="info" size={12} />
    <span
      >{INT_FMT.format(hiddenUntracked)} more untracked {hiddenUntracked === 1 ? 'file' : 'files'} not shown{virtualAll ? ' and not included' : ''}. If they’re
      build output or dependencies, add them to <code>.gitignore</code>.</span
    >
  </p>
{/if}

<style>
  .wp-untracked-cap {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    margin: 4px 10px 6px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-xs);
    line-height: 1.4;
  }
  .wp-untracked-cap code { font-size: var(--fs-xs); }
</style>
