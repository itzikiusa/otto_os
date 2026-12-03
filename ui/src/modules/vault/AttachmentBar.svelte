<script lang="ts">
  // Inline status for paste/drop attachments above the note editor: one row
  // per file while it saves, and a failed save stays as an error row with
  // Retry (same bytes) and Dismiss. A saved file's embed is inserted at the
  // cursor of the note it was dropped into — never into another note.
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { formatBytes } from '../../lib/metric-format';
  import { vault } from './vault.svelte';
  import { attachmentUploads } from './attachmentStore.svelte';

  interface Props {
    /** The open note (anchors the vault's `./` attachment settings). */
    note: string | null;
    /** Insert at the cursor if `note` is still the edited note; false otherwise. */
    insert: (text: string, note: string | null) => boolean;
  }
  let { note, insert }: Props = $props();

  const items = $derived(attachmentUploads.forNote(vault.current?.id, note));

  /** Queue `files` from one paste/drop; each saves independently. */
  export function add(files: File[], source: 'paste' | 'drop'): void {
    const v = vault.current;
    if (!v) return;
    attachmentUploads.enqueue(vault.wsId, v.id, note, files, source, insert);
  }

  function send(id: number): void {
    void attachmentUploads.send(id, insert, (vaultId) => vault.current?.id === vaultId);
  }

  function dismiss(id: number): void {
    attachmentUploads.dismiss(id);
  }

  function iconForFile(file: File): IconName {
    if (file.type.startsWith('image/')) return 'image';
    if (file.type.startsWith('text/') || /\.(json|ya?ml|ts|js|rs|go|py|sh|sql|md)$/i.test(file.name)) return 'code';
    return 'file';
  }
</script>

{#if items.length}
  <div class="att">
    {#each items as it (it.id)}
      {#if it.saving}
        <div class="att-saving"><Icon name={iconForFile(it.file)} size={13} /> Saving {it.label} ({formatBytes(it.file.size)})…</div>
      {:else}
        <LoadState
          variant="compact"
          what="attachment"
          errorTitle={`Couldn’t attach ${it.label}`}
          error={it.error}
          empty
          onretry={it.retry ? () => void send(it.id) : undefined}
        >
          {#snippet errorActions()}
            <button class="icon-btn" aria-label="Dismiss" title="Dismiss" onclick={() => dismiss(it.id)}>
              <Icon name="x" size={12} />
            </button>
          {/snippet}
        </LoadState>
      {/if}
    {/each}
  </div>
{/if}

<style>
  .att {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block: 6px;
    padding-inline: 12px;
  }
  .att-saving {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    padding: 4px 8px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    color: var(--text);
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .att-saving :global(svg) {
    flex: none;
    color: var(--info);
  }
</style>
