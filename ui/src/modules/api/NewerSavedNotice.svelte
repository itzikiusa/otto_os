<script lang="ts">
  // What the person must know about the active tab: its request was saved
  // elsewhere since the (edited) tab was loaded, or credentials it had are gone
  // since a reload (never stored, and never taken from another version).
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';

  const newer = $derived(apiClient.changedElsewhere(apiClient.draft));
  const lost = $derived(apiClient.lostCredentials(apiClient.draft));
  const text = $derived([
    newer ? 'This request was changed elsewhere. Your version is kept, and Save asks before it replaces the newer one.' : '',
    lost.length ? `Credentials are not kept across a reload. Enter them again: ${lost.join(', ')}.` : '',
  ].filter(Boolean).join(' '));
</script>

{#if text}
  <div class="newer-saved" role="note" data-testid="api-newer-saved" use:announceShown={text}>
    <Icon name="info" size={13} />
    <span>{text}</span>
    {#if newer}
      <button type="button" class="btn small" onclick={() => void apiClient.loadNewerVersion()}>Load newer version</button>
    {/if}
  </div>
{/if}

<style>
  .newer-saved { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 6px 10px; border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); }
  .newer-saved :global(svg) { flex-shrink: 0; }
  span { flex: 1; min-width: 0; overflow-wrap: anywhere; }
</style>
