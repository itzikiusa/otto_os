<script lang="ts">
  // Side-by-side disk conflict comparison modal for Vault NoteView.
  import Modal from '../../lib/components/Modal.svelte';
  import DiffView from '../../lib/components/DiffView.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';

  interface Props {
    loading: boolean;
    error: string;
    diskRaw: string;
    draft: string;
    onretry: () => void;
    onkeep: () => void;
    ondiscard: () => void;
    onclose: () => void;
  }
  let { loading, error, diskRaw, draft, onretry, onkeep, ondiscard, onclose }: Props = $props();
</script>

<Modal title="Compare your draft with disk" width={920} {onclose}>
  {#if loading}
    <LoadState what="disk version" variant="compact" loading empty />
  {:else if error}
    <LoadState what="disk version" errorTitle="Couldn’t read disk version" variant="compact" {error} empty {onretry} />
  {:else}
    <div class="cmp-cols">
      <span>On disk</span>
      <span>Your draft</span>
    </div>
    <div class="cmp-diff">
      <DiffView before={diskRaw} after={draft} mode="split" contextLines={3} />
    </div>
  {/if}
  {#snippet footer()}
    <button type="button" class="btn small" onclick={onkeep}>Keep my edits</button>
    <button type="button" class="btn small danger" onclick={ondiscard}>Discard my edits…</button>
    <button type="button" class="btn small primary" onclick={onclose}>Close</button>
  {/snippet}
</Modal>

<style>
  .cmp-cols {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 8px;
    margin-block-end: 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .cmp-diff {
    max-block-size: 60vh;
    overflow: auto;
  }
</style>
