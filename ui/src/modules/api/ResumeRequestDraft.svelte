<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';

  // Back hides the tab strip on phones. Offer a way back to the active
  // draft (or the first edited tab) even when collections fail to load.
  let { onresume }: { onresume: (index: number) => void } = $props();
  const index = $derived(apiClient.isDirty(apiClient.draft)
    ? apiClient.activeTab
    : apiClient.tabs.findIndex((tab) => apiClient.isDirty(tab)));
</script>

{#if index >= 0}
  <button type="button" class="btn ghost resume-draft" onclick={() => onresume(index)}>
    <Icon name="edit" size={14} /> Resume draft
    <span dir="auto">{apiClient.tabLabel(apiClient.tabs[index])}</span>
  </button>
{/if}

<style>
  .resume-draft {
    flex: none;
    min-block-size: 44px;
    justify-content: flex-start;
    margin-inline: var(--sp-3);
  }
  .resume-draft span {
    min-inline-size: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    color: var(--text-dim);
  }
</style>
