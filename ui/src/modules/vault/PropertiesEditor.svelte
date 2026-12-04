<script lang="ts">
  import { vault } from './vault.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { PROPERTY_FIELDS, patchProperties, readProperties } from './properties';
  import { clearPropertyDraft, getPropertyDraft, setPropertyDraft } from './vaultNavigation';
  let editing = $state(false);
  let base = $state('');
  let initialValues = $state<Record<string, string>>({});
  let values = $state<Record<string, string>>({});
  let error = $state('');

  $effect(() => {
    const id = vault.current?.id;
    const path = vault.notePath;
    if (!id || !path) {
      editing = false;
      return;
    }
    const parked = getPropertyDraft(id, path);
    if (parked) {
      base = parked.base;
      initialValues = { ...parked.initialValues };
      values = { ...parked.values };
      editing = true;
      error = '';
    } else {
      editing = false;
      error = '';
    }
  });

  function syncDraft(): void {
    if (!editing || !vault.current || !vault.notePath) return;
    setPropertyDraft(vault.current.id, vault.notePath, { base, initialValues, values });
  }

  const preview = $derived.by(() => {
    if (!editing) return '';
    try { return patchProperties(base, values); } catch { return ''; }
  });
  function begin() {
    error = '';
    try {
      base = vault.draft;
      initialValues = readProperties(base);
      values = { ...initialValues };
      editing = true;
      syncDraft();
    } catch (e) { error = String(e); }
  }
  function cancel() {
    if (vault.current && vault.notePath) clearPropertyDraft(vault.current.id, vault.notePath);
    editing = false;
    error = '';
  }
  async function apply() {
    if (vault.draft !== base) { error = 'This note changed. Cancel and reopen properties to use the latest version.'; return; }
    if (!preview) return;
    vault.onDraftChange(preview);
    if (await vault.saveNow()) {
      if (vault.current && vault.notePath) clearPropertyDraft(vault.current.id, vault.notePath);
      editing = false;
    } else error = 'Properties remain in your draft. Resolve the save error or conflict before leaving.';
  }
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      cancel();
    }
  }
</script>

{#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
{#if editing}
  <form onsubmit={(e) => { e.preventDefault(); void apply(); }}>
    {#each PROPERTY_FIELDS as key (key)}
      <label>{key}<input dir="auto" class="input" aria-label={`Property ${key}`} bind:value={values[key]} oninput={syncDraft} placeholder={key === 'tags' || key === 'aliases' ? 'Comma-separated values' : ''} onkeydown={onKeydown} /></label>
    {/each}
    <details><summary>Preview source</summary><pre>{preview}</pre></details>
    <div class="actions">
      <button type="submit" class="btn small primary" disabled={vault.saving || vault.conflict}>Save properties</button>
      <button type="button" class="btn small" onclick={cancel}>Cancel</button>
    </div>
  </form>
{:else}
  <button type="button" class="btn small edit" disabled={!vault.note || vault.note.meta.parse_error} onclick={begin}>Edit properties</button>
{/if}

<style>
  form { display: grid; gap: 8px; padding: 6px; }
  label { display: grid; gap: 2px; font-size: var(--fs-s); color: var(--text-dim); }
  .actions { display: flex; gap: 6px; flex-wrap: wrap; }
  .edit { margin: 4px; }
  .error { color: var(--danger); font-size: var(--fs-s); }
  pre { max-height: 250px; overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; font-size: var(--fs-xs); }
  summary { cursor: pointer; font-size: var(--fs-s); }
</style>
