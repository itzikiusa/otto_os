<script lang="ts">
  // One "Import" sheet for every way in: paste a curl command (opens it as a
  // request tab), a Postman / OpenAPI / HAR file (becomes a collection), or a
  // whole Postman account (every collection + environment via the Postman API).
  import ImportPreview from './ImportPreview.svelte';
  import { parseImportFile, type ImportedDoc } from '../../lib/api/importers';
  import { curlPreview } from '../../lib/stores/apiClient/curl';
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { apiClient, type PostmanSyncSummary } from '../../lib/stores/apiClient.svelte';
  /** The API client's home workspace: stable across workspace switches. */
  const homeWs = $derived(apiClient.wsId());
  import { plural } from '../../lib/plural';

  type Mode = 'curl' | 'file' | 'postman';
  interface Props {
    initial?: Mode;
    onclose: () => void;
    /** Called after a curl import opened its tab (so the page can show it). */
    onimported?: () => void;
  }
  let { initial = 'curl', onclose, onimported }: Props = $props();
  const idBase = $props.id();

  // svelte-ignore state_referenced_locally
  let mode = $state<Mode>(initial);
  const canEdit = $derived(apiClient.home.canEdit);
  const MODES: { id: Mode; label: string }[] = [
    { id: 'curl', label: 'curl command' },
    { id: 'file', label: 'File' },
    { id: 'postman', label: 'Postman account' },
  ];

  let curl = $state('');
  const options = $derived(curlPreview(curl));
  let review = $state.raw<{ doc: ImportedDoc; workspace: string } | null>(null);
  let fileError = $state('');
  let busy = $state(false);
  let pmKey = $state('');
  let pmRemember = $state(true);
  let pmSummary = $state.raw<PostmanSyncSummary | null>(null);
  let fileInput = $state<HTMLInputElement | null>(null);

  async function importCurl(): Promise<void> {
    busy = true;
    try {
      if (await apiClient.importCurl(curl)) {
        onimported?.();
        onclose();
      }
    } finally {
      busy = false;
    }
  }

  async function importFile(input: HTMLInputElement): Promise<void> {
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    busy = true;
    review = null;
    fileError = '';
    const workspace = homeWs;
    try {
      if (!workspace) throw new Error('Choose a workspace and try again.');
      if (file.size > 16 * 1024 * 1024) throw new Error('Choose a file smaller than 16 MB.');
      const doc = await parseImportFile(await file.text(), file.name);
      review = { doc, workspace };
    } catch (error) {
      fileError = error instanceof Error ? error.message : 'Couldn’t read this file. Choose a different export.';
    } finally {
      busy = false;
    }
  }

  async function applyFile(): Promise<void> {
    if (busy || !review || review.workspace !== homeWs || !canEdit) return;
    busy = true;
    try {
      const result = await apiClient.importParsed(review.doc, false, review.workspace);
      if (result.created) onclose();
      else fileError = 'Couldn’t save the import. Check access and try again.';
    } catch {
      fileError = 'Import interrupted. Check the collection list before trying again.';
    } finally {
      busy = false;
    }
  }

  async function syncPostman(): Promise<void> {
    const targetWorkspaceId = homeWs;
    if (!targetWorkspaceId) return;
    busy = true;
    pmSummary = null;
    try {
      const summary = await apiClient.postmanSyncDetailed(pmKey.trim(), pmRemember, targetWorkspaceId);
      // Keep the modal open on partial or full failure so users can review
      // what succeeded vs failed and retry without losing their key (UX #87).
      if (summary.ok && summary.failed.length === 0) {
        onclose();
      } else {
        pmSummary = summary;
      }
    } finally {
      busy = false;
    }
  }

</script>

<Modal title="Import" width={560} dismissable={!busy} {onclose}>
  <Tabs size="s" label="Import from" tabs={MODES} value={mode} onchange={(id) => { if (!busy) mode = id; }} {idBase} />
  <div class="imp" role="tabpanel" id="{idBase}-panel-{mode}" aria-labelledby="{idBase}-tab-{mode}">
    {#if mode === 'curl'}
      <p class="lead">Paste a <code>curl</code> command, for example from your browser’s dev tools (“Copy as cURL”). It opens as a new, unsaved request.</p>
      <textarea dir="ltr" class="input mono curl" rows="6" bind:value={curl} spellcheck="false" aria-label="curl command"
        placeholder={"curl https://api.example.com/v1/users \\\n  -H 'Authorization: Bearer {{api_token}}'"}></textarea>
      {#if options.skipped.length}
        <div class="pm-summary" use:announceShown={'Some curl options will be skipped'}>
          <strong>Skipped options</strong>
          <code dir="ltr">{options.skipped.join(', ')}</code>
          Check the URL, authentication and request settings before sending.
        </div>
      {/if}
      {#if options.settings?.verify_ssl === false}<p class="pm-summary">This command turns off TLS certificate verification.</p>{/if}
      <p class="hint">Tip: pasting a curl command straight into the URL field works too.</p>
    {:else if mode === 'file'}
      {#if !review}
      <p class="lead">Turn an exported file into a collection with its folders and requests. Otto recognizes <strong>Postman v2.1</strong> collections and environments, <strong>OpenAPI 3 / Swagger</strong> (JSON or YAML) and <strong>HAR</strong> recordings.</p>
      {/if}
      <input bind:this={fileInput} type="file" accept=".json,.har,.yaml,.yml" hidden disabled={!canEdit || busy} onchange={(e) => void importFile(e.currentTarget as HTMLInputElement)} />
      <button type="button" class="btn pick" disabled={!canEdit || busy} onclick={() => fileInput?.click()}>
        <Icon name="file" size={13} />{review ? "Choose another file…" : "Choose file…"}
      </button>
      {#if fileError}<p class="pm-summary" use:announceShown={fileError}>{fileError}</p>{/if}
      {#if review}
        {#key review}<ImportPreview doc={review.doc} />{/key}
        {#if review.workspace !== homeWs}<p class="pm-summary">Workspace changed. Choose the file again.</p>{/if}
      {:else if busy}
        <p class="hint" use:announceShown={'Reading file'}>Reading file…</p>
      {/if}
      {#if !canEdit}<p class="hint">You have viewer access, so you can’t add collections.</p>{/if}
    {:else}
      <p class="lead">Fetch <strong>every collection and environment</strong> from your Postman account in one go, using a Postman API key (postman.co → Settings → API keys). Otto calls api.getpostman.com from the daemon.</p>
      <div class="field">
        <label for="pm-key">Postman API key</label>
        <input id="pm-key" class="input" type="password" bind:value={pmKey} placeholder="PMAK-…" autocomplete="off" disabled={!canEdit || busy} />
        <span class="hint">Leave empty to reuse a key you saved before.</span>
      </div>
      <label class="checkbox-row"><input type="checkbox" bind:checked={pmRemember} disabled={!canEdit || busy} /> Remember the key in the macOS Keychain</label>
      {#if pmSummary}
        <div class="pm-summary" use:announceShown={pmSummary.ok ? `Imported ${plural(pmSummary.cols, 'collection')} and ${plural(pmSummary.envs, 'environment')} with ${plural(pmSummary.failed.length, 'issue')}` : 'Postman sync did not complete'}>
          <div class="pm-summary-head">
            <Icon name="warning" size={14} />
            <span>
              {#if pmSummary.ok}
                Imported {plural(pmSummary.cols, 'collection')} and {plural(pmSummary.envs, 'environment')}, with {plural(pmSummary.failed.length, 'issue')}:
              {:else}
                Postman sync didn’t complete:
              {/if}
            </span>
          </div>
          <ul class="pm-failed">
            {#each pmSummary.failed as item, idx (idx)}
              <li><strong>{item.name}</strong> — {item.error}</li>
            {/each}
          </ul>
        </div>
      {/if}
    {/if}
  </div>
  {#snippet footer()}
    <button class="btn" disabled={busy} onclick={onclose}>{pmSummary ? 'Close' : 'Cancel'}</button>
    {#if mode === 'curl'}
      <button class="btn primary" onclick={importCurl} disabled={busy || !curl.trim()}>{busy ? 'Importing…' : 'Open as request'}</button>
    {:else if mode === 'file' && review}
      <button class="btn primary" onclick={applyFile} disabled={busy || !canEdit || homeWs !== review.workspace || (review.doc.format !== 'postman-env' && !review.doc.requests.length)}>
        {busy ? 'Importing…' : review.doc.format === 'postman-env' ? 'Import environment' : 'Import collection'}
      </button>
    {:else if mode === 'postman'}
      <button class="btn primary" onclick={syncPostman} disabled={busy || !canEdit}>{busy ? 'Importing…' : pmSummary ? 'Import again' : 'Import everything'}</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .imp {
    display: flex;
    flex-direction: column;
    gap: 10px;
    overflow-wrap: anywhere;
    padding-block-start: 10px;
  }
  .lead {
    margin: 0;
    font-size: var(--fs-m);
    line-height: 1.5;
    color: var(--text);
  }
  .hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .curl {
    width: 100%;
    font-size: var(--fs-s);
  }
  .pick {
    align-self: flex-start;
  }
  .pm-summary {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
    border-radius: var(--radius-m);
    border: 1px solid color-mix(in srgb, var(--warning) 35%, transparent);
    background: var(--warning-soft);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .pm-summary-head {
    display: flex;
    align-items: center;
    gap: 6px;
    font-weight: 500;
  }
  .pm-summary-head :global(svg) {
    color: var(--warning);
    flex-shrink: 0;
  }
  .pm-failed {
    margin: 0;
    padding-inline-start: 18px;
    max-height: 140px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: var(--fs-xs);
  }
  code {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
</style>
