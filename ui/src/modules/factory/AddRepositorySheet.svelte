<script lang="ts">
  // One more repository for an open run: which one, and what has to be done
  // there. The lead reads the note and gives it its tasks at the next safe
  // point; the repository gets its own branch like the others.
  import type { FactoryItemDetail } from '../../lib/api/types';
  import { addFactoryRepository } from '../../lib/api/factory';
  import { announceShown } from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toasts } from '../../lib/toast.svelte';
  import { factory } from './factoryStore.svelte';
  import RepoPicker from './setup/RepoPicker.svelte';
  import type { RepoChoice } from './setup/pickerModel';

  let { item, onclose }: { item: FactoryItemDetail; onclose: () => void } = $props();
  const uid = $props.id();
  let repo = $state.raw<RepoChoice | null>(null);
  let note = $state('');
  let busy = $state(false);
  let error = $state('');
  const bytes = $derived(new TextEncoder().encode(note.trim()).length);

  async function add(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!repo || busy || bytes > 2000) return;
    busy = true;
    error = '';
    try {
      factory.put(await addFactoryRepository(item.id, { ...(repo.id ? { repo_id: repo.id } : { path: repo.path }), ...(note.trim() ? { note: note.trim() } : {}) }));
      toasts.success(`Added ${repo.name}`, 'The lead gives it its tasks next.');
      onclose();
    } catch (err) {
      error = loadErrorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Add a repository" width={520} {onclose} dismissable={!busy} dirty={!!note.trim()}>
  <form id="{uid}-f" class="ar" onsubmit={add} data-testid="add-repository">
    <p>The run also changes this repository, on a branch of its own. The lead decides which tasks it needs.</p>
    <div class="field"><span class="field-label">Repository</span>
      <RepoPicker workspaceId={item.workspace_id} value={repo} disabled={busy} describedby={error ? `${uid}-e` : undefined} onchange={(r) => { repo = r; error = ''; }} />
    </div>
    <div class="field"><label for="{uid}-n">What has to change there?</label>
      <textarea id="{uid}-n" class="input" rows="4" dir="auto" bind:value={note} disabled={busy}></textarea>
      {#if bytes > 2000}<p class="field-error">{bytes} of 2,000 bytes.</p>{/if}
    </div>
    {#if error}<p class="field-error" id="{uid}-e" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  </form>
  {#snippet footer()}
    <button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button type="submit" form="{uid}-f" class="btn primary" disabled={busy || !repo || bytes > 2000} data-testid="add-repository-submit">Add repository</button>
  {/snippet}
</Modal>

<style>
  .ar { display: flex; flex-direction: column; gap: var(--sp-6); }
  .ar p { margin: 0; font-size: var(--fs-m); color: var(--text-dim); }
  .ar p.field-error { color: var(--danger); font-size: var(--fs-s); }
</style>
