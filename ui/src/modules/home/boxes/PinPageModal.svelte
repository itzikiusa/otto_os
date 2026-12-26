<script lang="ts">
  // Pin a page to Home: an HTML file on the daemon's Mac, or a web address.
  import * as browserApi from '../../../lib/api/browser';
  import type { StatusPageItem } from '../../../lib/api/types';
  import Modal from '../../../lib/components/Modal.svelte';
  import FolderPicker from '../../../lib/components/FolderPicker.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { loadErrorText } from '../../../lib/loadError';

  let { workspaceId, onpinned, onclose }: { workspaceId: string; onpinned: (page: StatusPageItem) => void; onclose: () => void } = $props();
  const uid = $props.id();
  let target = $state('');
  let title = $state('');
  let picking = $state(false);
  let saving = $state(false);
  let error = $state('');

  async function save(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const what = target.trim();
    if (!what || saving) return;
    saving = true;
    error = '';
    const isPath = /^(?:[/~]|file:)/i.test(what);
    try {
      const name = title.trim() || undefined;
      onpinned(await browserApi.pinStatusPage(workspaceId, isPath
        ? { path: /^file:/i.test(what) ? decodeURIComponent(new URL(what).pathname) : what, title: name }
        : { url: /^https?:\/\//i.test(what) ? what : `https://${what}`, title: name }));
    } catch (err) {
      error = loadErrorText(err);
    } finally {
      saving = false;
    }
  }
</script>

<Modal title="Pin a page" width={480} {onclose}>
  <form id="{uid}-form" onsubmit={save}>
    <div class="field">
      <label for="{uid}-target">HTML file or web address</label>
      <div class="pair">
        <input class="input" id="{uid}-target" type="text" dir="ltr" placeholder="e.g. ~/reports/status.html" autocapitalize="off" spellcheck="false" bind:value={target}
          aria-invalid={!!error} aria-describedby={error ? `${uid}-error` : `${uid}-hint`} />
        <button type="button" class="btn" onclick={() => { picking = true; }}>Browse…</button>
      </div>
      <span class="hint" id="{uid}-hint">Everyone in this workspace sees it on Home. The page runs apart from Otto and follows changes to the file.</span>
    </div>
    <div class="field">
      <label for="{uid}-title">Title (optional)</label>
      <input class="input" id="{uid}-title" type="text" dir="auto" placeholder="From the file or address" maxlength="200" bind:value={title} />
    </div>
    {#if error}<p class="error" id="{uid}-error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  </form>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
    <button type="submit" form="{uid}-form" class="btn primary" disabled={!target.trim() || saving}>{saving ? 'Pinning…' : 'Pin page'}</button>
  {/snippet}
</Modal>
{#if picking}
  <FolderPicker title="Choose an HTML file" files onpick={(path) => { target = path; picking = false; }} onclose={() => { picking = false; }} />
{/if}

<style>
  form { display: flex; flex-direction: column; gap: var(--sp-6); }
  .pair { display: flex; gap: var(--sp-4); }
  .pair > :global(.input) { flex: 1; min-inline-size: 0; }
  .error { margin: 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
</style>
