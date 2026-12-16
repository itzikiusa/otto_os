<script lang="ts">
  import LoadState from '../lib/components/LoadState.svelte';

  // Drafts and writes outlive the open tab. The drawer owns their lifetime.
  let { notes, canEditNotes, saveState, notesError, onNotesInput, flushNotes }: {
    notes: string;
    canEditNotes: boolean;
    saveState: 'idle' | 'saving' | 'saved' | 'error';
    notesError: string;
    onNotesInput: (value: string) => void;
    flushNotes: () => Promise<void>;
  } = $props();
</script>

<div class="notes-wrap">
  <textarea dir="auto"
    class="notes"
    aria-label="Workspace notes"
    value={notes}
    oninput={(event) => onNotesInput(event.currentTarget.value)}
    readonly={!canEditNotes}
    title={canEditNotes ? undefined : 'Workspace admins can edit this'}
    placeholder={canEditNotes ? 'Workspace notes (markdown)…' : 'No workspace notes yet.'}
    spellcheck="false"
  ></textarea>
  <div class="notes-foot">
    <LoadState what="workspace notes" errorTitle="Notes not saved" variant="compact"
      error={saveState === 'error' ? notesError : null} empty onretry={() => void flushNotes()} />
    {#if !canEditNotes}<span class="dim">Workspace admins can edit this.</span>{/if}
    {#if saveState === 'saving'}<span class="dim">Saving…</span>
    {:else if saveState === 'saved'}<span class="dim">Saved</span>
    {:else if saveState !== 'error'}<span class="dim">Saved to this workspace as you type</span>{/if}
  </div>
</div>

<style>
  .notes-wrap { display: flex; flex-direction: column; block-size: 100%; }
  .notes { flex: 1; border: none; resize: none; background: transparent; padding: 12px; font-family: var(--font-ui); font-size: var(--fs-m); line-height: 1.6; color: var(--text); outline: none; }
  .notes:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .notes-foot { padding-block: 4px 8px; padding-inline: 12px; font-size: var(--fs-xs); }
</style>
