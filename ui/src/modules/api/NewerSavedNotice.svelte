<script lang="ts">
  // The active tab has unsaved edits and its request was saved elsewhere since
  // the tab was loaded: says so, and offers the newer version.
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';

  const TEXT = 'This request was changed elsewhere. Your version is kept, and Save asks before it replaces the newer one.';
  const shown = $derived(apiClient.changedElsewhere(apiClient.draft));
</script>

{#if shown}
  <div class="newer-saved" role="note" data-testid="api-newer-saved" use:announceShown={TEXT}>
    <Icon name="info" size={13} />
    <span>{TEXT}</span>
    <button type="button" class="btn small" onclick={() => void apiClient.loadNewerVersion()}>Load newer version</button>
  </div>
{/if}

<style>
  .newer-saved { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 6px 10px; border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); }
  .newer-saved :global(svg) { flex-shrink: 0; }
  span { flex: 1; min-width: 0; }
</style>
