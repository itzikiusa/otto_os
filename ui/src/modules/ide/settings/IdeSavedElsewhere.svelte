<script lang="ts">
  // One quiet line above a form with unsaved edits whose saved version changed in another
  // window: the edits stay, and the person decides.
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';

  const TEXT = 'This was changed in another window. Your edits are kept; saving replaces the saved version.';
  let { onload }: { onload: () => void } = $props();
</script>

<div class="moved" use:announceShown={TEXT} data-testid="ide-saved-elsewhere">
  <Icon name="warning" size={12} />
  <span class="msg">{TEXT}</span>
  <button type="button" class="btn small ghost" title="Discard your edits and show the saved version" onclick={onload}>Load saved version</button>
</div>

<style>
  .moved {
    display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap;
    padding-block: 2px; padding-inline: var(--sp-3); border-radius: var(--radius-s);
    background: var(--warning-soft); color: var(--text); font-size: var(--fs-xs);
  }
  .moved :global(svg) { color: var(--warning); flex-shrink: 0; }
  .msg { flex: 1; min-inline-size: 200px; }
</style>
