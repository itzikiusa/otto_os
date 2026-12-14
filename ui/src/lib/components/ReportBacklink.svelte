<script lang="ts">
  import Icon from './Icon.svelte';
  import { reportBacklink } from '../reportBacklinkStore.svelte';
</script>

{#if reportBacklink.visible}
  <div class="report-backlink">
    <button type="button" class="btn small" onclick={() => reportBacklink.back()}>
      <Icon name="chevronLeft" size={14} /><span>Back to report</span>
    </button>
  </div>
{/if}

<style>
  .report-backlink { display: flex; padding-block: var(--sp-2); padding-inline: var(--sp-4); }
</style>
