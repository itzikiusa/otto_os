<script lang="ts">
  // One "Import" sheet for every way in: paste a curl command (opens it as a
  // request tab), a Postman / OpenAPI / HAR file (becomes a collection), or a
  // whole Postman account (every collection + environment via the Postman API).
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { apiClient, type PostmanSyncSummary } from '../../lib/stores/apiClient.svelte';
  /** The API client's home workspace: stable across workspace switches. */
  const homeWs = $derived(apiClient.wsId());
  import { plural } from '../../lib/plural';
  import { repoLinks } from './repo/repoLinks.svelte';

  type Mode = 'curl' | 'file' | 'postman' | 'repo';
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
    { id: 'repo', label: 'Repository' },
  ];

  let curl = $state('');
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
    // Close right away — folders + requests are created and the
    // result is reported with a toast.
    onclose();
    await apiClient.importFile(file);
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

<Modal title="Import" width={520} {onclose}>
  <Tabs size="s" label="Import from" tabs={MODES} value={mode} onchange={(id) => (mode = id)} {idBase} />
  <div class="imp" role="tabpanel" id="{idBase}-panel-{mode}" aria-labelledby="{idBase}-tab-{mode}">
    {#if mode === 'curl'}
      <p class="lead">Paste a <code>curl</code> command, for example from your browser’s dev tools (“Copy as cURL”). It opens as a new, unsaved request.</p>
      <textarea dir="ltr" class="input mono curl grow" style:--min-rows={8} bind:value={curl} spellcheck="false" aria-label="curl command"
        placeholder={"curl https://api.example.com/v1/users \\\n  -H 'Authorization: Bearer {{api_token}}'"}></textarea>
      <p class="hint">Tip: pasting a curl command straight into the URL field works too.</p>
    {:else if mode === 'file'}
      <p class="lead">Turn an exported file into a collection with its folders and requests. Otto recognises <strong>Postman v2.1</strong> collections and environments, <strong>OpenAPI 3 / Swagger</strong> (JSON or YAML) and <strong>HAR</strong> recordings.</p>
      <input bind:this={fileInput} type="file" accept=".json,.har,.yaml,.yml" hidden disabled={!canEdit} onchange={(e) => void importFile(e.currentTarget as HTMLInputElement)} />
      <button type="button" class="btn pick" disabled={!canEdit} onclick={() => fileInput?.click()}>
        <Icon name="file" size={13} />Choose file…
      </button>
      {#if !canEdit}<p class="hint">You have viewer access, so you can’t add collections.</p>{/if}
    {:else if mode === 'repo'}
      <p class="lead">Read the code of a repository and get a collection with its folders, parameters, logins and example bodies, plus the full OpenAPI document. No request is sent.</p>
      <button type="button" class="btn pick" disabled={!canEdit} onclick={() => { onclose(); repoLinks.open(); }}>
        <Icon name="branch" size={13} />Choose a repository…
      </button>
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
    <button class="btn" onclick={onclose}>{pmSummary ? 'Close' : 'Cancel'}</button>
    {#if mode === 'curl'}
      <button class="btn primary" onclick={importCurl} disabled={busy || !curl.trim()} title={curl.trim() ? undefined : 'Paste a curl command first'}>{busy ? 'Importing…' : 'Open as request'}</button>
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
