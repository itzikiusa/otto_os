<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  // Workspace-wide Rename Symbol Modal (`⇧F6`), and the same preview for a language
  // server's multi-file edit (a refactor or source action) before it applies.
  import { announceShown } from '../../../lib/announce.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { plural } from '../../../lib/plural';
  import { ide } from '../ideStore.svelte';
  import { ideEditPreview } from '../shell/ideEditPreview.svelte';

  let renameMode = $state<'preview' | 'apply' | null>(null);
  // Rename applies only a preview the user has seen, for the name now in the box.
  const previewed = $derived(
    ide.renameState.edits.length > 0 && ide.renameState.previewedName === ide.renameState.newName.trim(),
  );

  async function runRenameAction(mode: 'preview' | 'apply'): Promise<void> {
    renameMode = mode;
    try {
      if (mode === 'preview') await ide.previewRename();
      else await ide.applyRename();
    } finally {
      renameMode = null;
    }
  }
</script>

{#if ideEditPreview.current}
  {@const preview = ideEditPreview.current}
  <Modal title={preview.title} width={580} onclose={() => preview.decide(false)}>
    <div class="rename-preview" data-testid="ide-edit-preview">
      <div class="rename-summary">Updates {plural(preview.files.length, 'file')}</div>
      {#if preview.note}<div class="rename-source" data-testid="ide-edit-preview-note">{preview.note}</div>{/if}
      {#each preview.files as edit (edit.path)}
        <div class="rename-file" dir="ltr">
          <div class="rename-file-head">{ide.relativePath(edit.path)} ({plural(edit.occurrences, 'change')})</div>
          {#each edit.preview_lines as pl (`${edit.path}:${pl.line}`)}
            {#if pl.before}<div class="rename-before">- L{pl.line}: {pl.before}</div>{/if}
            {#if pl.after || !pl.before}<div class="rename-after">+ L{pl.line}: {pl.after}</div>{/if}
          {/each}
        </div>
      {/each}
    </div>
    {#snippet footer()}
      <button type="button" class="btn" onclick={() => preview.decide(false)}>Cancel</button>
      <button type="button" class="btn primary" onclick={() => preview.decide(true)}>Apply</button>
    {/snippet}
  </Modal>
{:else if ide.renameState.open}
  <Modal
    title="Rename symbol across workspace"
    width={580}
    dismissable={!ide.renameState.loading}
    onclose={() => (ide.renameState.open = false)}
  >
    <div class="rename-modal">
      {#if ide.renameState.symbol}
        <div class="rename-origin" dir="ltr">
          Renaming <code>{ide.renameState.symbol}</code> in {ide.relativePath(ide.renameState.path)}
        </div>
      {/if}
      <div class="rename-row">
        <input
          class="rename-input"
          type="text"
          dir="ltr"
          data-autofocus
          aria-label="New symbol name"
          placeholder="New identifier name…"
          bind:value={ide.renameState.newName}
          onkeydown={(e) => {
            if (e.key === 'Enter' && !isImeComposing(e) && !ide.renameState.loading && ide.renameState.newName.trim()) {
              e.preventDefault();
              void runRenameAction(previewed ? 'apply' : 'preview');
            }
          }}
        />
        <button
          type="button"
          class="btn small"
          disabled={!ide.renameState.newName.trim() || ide.renameState.loading}
          onclick={() => void runRenameAction('preview')}
        >
          {ide.renameState.loading && renameMode === 'preview' ? 'Previewing…' : 'Preview'}
        </button>
      </div>

      {#if ide.renameState.error}
        <p class="rename-err" use:announceShown={{ text: ide.renameState.error, assertive: true }}>
          {ide.renameState.error}
        </p>
      {/if}

      {#if ide.renameState.edits.length > 0}
        <div class="rename-preview">
          <div class="rename-summary">Updates across {plural(ide.renameState.edits.length, 'file')}</div>
          {#if ide.renameState.source === 'text'}
            <div class="rename-source" data-testid="ide-rename-text-match">
              Text match: no language server answered, so these are whole-word matches in files of the same language. Check each one before renaming.
            </div>
          {/if}
          {#each ide.renameState.edits as edit (edit.path)}
            <div class="rename-file" dir="ltr">
              <div class="rename-file-head">
                {ide.relativePath(edit.path)} ({plural(edit.occurrences, 'occurrence')})
              </div>
              {#each edit.preview_lines.slice(0, 3) as pl (`${edit.path}:${pl.line}`)}
                <div class="rename-before">- L{pl.line}: {pl.before}</div>
                <div class="rename-after">+ L{pl.line}: {pl.after}</div>
              {/each}
            </div>
          {/each}
        </div>
      {/if}
    </div>

    {#snippet footer()}
      <button type="button" class="btn" disabled={ide.renameState.loading} onclick={() => (ide.renameState.open = false)}>
        Cancel
      </button>
      <button
        type="button"
        class="btn primary"
        disabled={!previewed || ide.renameState.loading}
        title={previewed ? undefined : 'Preview the changes first'}
        onclick={() => void runRenameAction('apply')}
      >
        {ide.renameState.loading && renameMode === 'apply' ? 'Renaming…' : 'Rename'}
      </button>
    {/snippet}
  </Modal>
{/if}

<style>
  .rename-modal { display: flex; flex-direction: column; gap: 10px; }
  .rename-origin { font-size: var(--fs-xs); color: var(--text-dim); }
  .rename-origin code { font-family: var(--font-mono); color: var(--text); }
  .rename-row { display: flex; gap: var(--sp-3); }
  .rename-input {
    flex: 1; block-size: 32px; padding-inline: 10px; font-family: var(--font-mono); font-size: var(--fs-s);
    background: var(--surface-2); color: var(--text); border: 1px solid var(--control-border); border-radius: var(--radius-s);
  }
  .rename-err { margin: 0; color: var(--danger); font-size: var(--fs-xs); }
  .rename-preview {
    display: flex; flex-direction: column; gap: var(--sp-3); max-block-size: 240px; overflow-y: auto;
    padding: var(--sp-4) 10px; background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); font-size: var(--fs-xs);
  }
  .rename-summary { font-weight: 600; }
  .rename-source { color: var(--text-dim); }
  .rename-file { font-family: var(--font-mono); font-size: var(--fs-xs); border-block-start: 1px solid var(--border); padding-block-start: var(--sp-2); }
  .rename-file-head { color: var(--text-dim); }
  .rename-before { color: var(--danger); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .rename-after { color: var(--success); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
