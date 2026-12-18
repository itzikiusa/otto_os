<script lang="ts">
  // Import Story dialog — choose a Jira/Linear/Confluence account, pick source kind,
  // search for and pick a source, optionally set cwd + watch. Calls product.importStory()
  // then selects the new story and closes.
  import { untrack } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import PathField from '../../lib/components/PathField.svelte';
  import { issueAccounts } from '../../lib/stores/issueAccounts.svelte';
  import { product } from '../../lib/stores/product.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { router } from '../../lib/router.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import type { IssueAccount } from '../../lib/api/types';
  import SourceSearch from './SourceSearch.svelte';

  interface Props {
    onclose: () => void;
    onimported?: () => void;
  }
  let { onclose, onimported }: Props = $props();

  // ── form state ────────────────────────────────────────────────────────────
  let accounts: IssueAccount[] = $state.raw([]);
  let accountsLoading = $state(true);
  let accountsError = $state('');

  let accountId = $state('');
  let sourceKind: 'jira' | 'confluence' = $state('jira');
  // A Linear account has issues only ('jira' is the tracker-issue kind for
  // either provider; the account decides where it is fetched from).
  const accountProvider = $derived(accounts.find((a) => a.id === accountId)?.provider ?? 'jira');
  const isLinear = $derived(accountProvider === 'linear');
  $effect(() => {
    if (isLinear && sourceKind === 'confluence') sourceKind = 'jira';
  });

  // Picked via SourceSearch
  let selectedKey = $state('');
  let selectedLabel = $state('');

  // Manual fallback
  let showManual = $state(false);
  let manualKey = $state('');

  let cwd = $state('');
  let watchEnabled = $state(false);

  let submitting = $state(false);
  let formError = $state('');
  // Codex UX #90: record the imported story ID immediately after importStory()
  // succeeds so retrying a failed open selects the existing story instead of
  // importing a duplicate.
  let importedStory = $state<{ id: string; key: string; title: string } | null>(null);


  // ── load accounts on mount ────────────────────────────────────────────────
  // Untracked: the loader reads the account cache gate synchronously, and a
  // tracked read would re-run it once a cold cache fills.
  $effect(() => {
    untrack(() => void loadAccounts());
  });

  let accountsReqId = 0;
  async function loadAccounts(): Promise<void> {
    const reqId = ++accountsReqId;
    accountsLoading = true;
    accountsError = '';
    try {
      const next = await issueAccounts.load();
      if (reqId !== accountsReqId) return;
      accounts = next;
      if (accounts.length > 0 && !accounts.some((a) => a.id === accountId)) accountId = accounts[0].id;
    } catch (e) {
      if (reqId === accountsReqId) accountsError = loadErrorText(e);
    } finally {
      if (reqId === accountsReqId) accountsLoading = false;
    }
  }

  // ── reset the picked selection when the account or source kind changes ─────
  // Explicit handler (NOT an $effect): an $effect that writes selectedKey could
  // re-run and spuriously clear a valid pick. This only fires on a real change.
  function resetSelection(): void {
    selectedKey = '';
    selectedLabel = '';
    manualKey = '';
    showManual = false;
    importedStory = null;
    formError = '';
  }

  // ── helpers ───────────────────────────────────────────────────────────────

  // Normalise a raw user-entered key or URL:
  //  · Jira: extract PROJ-123 from a Jira browse URL (e.g. .../browse/PROJ-123)
  //          or from arbitrary pasted text that contains an issue key pattern.
  //  · Confluence: strip to numeric pageId from ?pageId=NNN or /pages/NNN/.
  function normaliseSourceKey(raw: string): string {
    const s = raw.trim();
    if (sourceKind === 'jira') {
      // https://xxx.atlassian.net/browse/PROJ-123 or text containing PROJ-123
      const m = s.match(/(?:\/browse\/|^|\s)([A-Z][A-Z0-9]{1,9}-\d+)(?:[/?#\s]|$)/);
      if (m) return m[1];
      return s;
    }
    // Confluence: Match ?pageId=NNN or /pages/NNN/
    const m = s.match(/(?:pageId=|\/pages\/)(\d+)/);
    if (m) return m[1];
    return s;
  }

  // The effective key submitted: manual field wins if filled, else selectedKey.
  const effectiveKey = $derived(
    showManual && manualKey.trim() ? normaliseSourceKey(manualKey) : selectedKey,
  );

  async function openImportedStory(id: string): Promise<void> {
    submitting = true;
    formError = '';
    try {
      await product.select(id);
      if (product.selectedId !== id) return;
      product.tab = 'overview';
      onimported?.();
      onclose();
    } catch (e) {
      formError = `Story was imported, but couldn’t be opened: ${loadErrorText(e)}`;
    } finally {
      submitting = false;
    }
  }

  async function submit(): Promise<void> {
    if (submitting) return;
    formError = '';
    const key = effectiveKey;
    if (!accountId) { formError = 'Pick an account.'; return; }
    if (!key) { formError = 'Pick an issue or page, or enter its key manually.'; return; }

    // If this exact key was already imported in this dialog session, only retry opening it.
    if (importedStory && importedStory.key === key) {
      await openImportedStory(importedStory.id);
      return;
    }

    const owns = product.captureSelection();
    submitting = true;
    try {
      const story = await product.importStory({
        source_kind: sourceKind,
        account_id: accountId,
        source_key: key,
        cwd: cwd.trim() || null,
        watch_enabled: watchEnabled,
      });
      // Record immediately so a subsequent open failure never re-imports a duplicate.
      importedStory = { id: story.id, key, title: story.title || key };
      if (owns()) await openImportedStory(story.id);
    } catch (e) {
      formError = loadErrorText(e);
    } finally {
      submitting = false;
    }
  }
</script>

<Modal title="Import story" width={480} dismissable={!submitting} {onclose}>
  {#snippet children()}
    {#if accountsLoading || accountsError}
      <LoadState
        what="your Jira / Linear / Confluence accounts"
        variant="compact"
        loading={accountsLoading}
        error={accountsError}
        empty
        onretry={() => void loadAccounts()}
      />
    {:else if accounts.length === 0}
      <div class="no-accounts">
        <Icon name="ticket" size={16} />
        <span>No Jira, Linear or Confluence account is connected yet. Add one to import issues and pages.</span>
      </div>
      <button class="btn small" onclick={() => { onclose(); router.go('settings/jira'); }}>
        <Icon name="plus" size={12} /> Add account in Settings
      </button>
    {:else}
      <!-- Account -->
      <div class="field">
        <label class="label" for="import-account">Account</label>
        <select id="import-account" class="input" bind:value={accountId} onchange={resetSelection}>
          {#each accounts as a (a.id)}
            <option value={a.id}>{a.label} ({a.base_url})</option>
          {/each}
        </select>
      </div>

      <!-- Source kind -->
      <div class="field">
        <span class="label">Source</span>
        <div class="kind-row">
          <label class="kind-opt" class:active={sourceKind === 'jira'}>
            <input type="radio" bind:group={sourceKind} value="jira" onchange={resetSelection} />
            <Icon name="ticket" size={13} />
            {isLinear ? 'Linear issue' : 'Jira issue'}
          </label>
          {#if !isLinear}
            <label class="kind-opt" class:active={sourceKind === 'confluence'}>
              <input type="radio" bind:group={sourceKind} value="confluence" onchange={resetSelection} />
              <Icon name="globe" size={13} />
              Confluence page
            </label>
          {/if}
        </div>
      </div>

      <!-- Selected chip (when a result has been picked) -->
      {#if selectedKey}
        <div class="selected-chip">
          <span class="selected-label">{selectedLabel || selectedKey}</span>
          <button
            class="change-btn"
            onclick={() => { selectedKey = ''; selectedLabel = ''; }}
          >
            Change
          </button>
        </div>
      {:else}
        <!-- SourceSearch picker -->
        <div class="field search-field">
          <span class="label">
            {sourceKind === 'jira' ? 'Issue' : 'Page'}
          </span>
          <SourceSearch
            {accountId}
            {sourceKind}
            provider={accountProvider}
            onpick={(s) => { selectedKey = s.key; selectedLabel = s.label; }}
          />
        </div>
      {/if}

      <!-- Manual fallback toggle -->
      <div class="manual-toggle-row">
        <button
          class="manual-toggle"
          type="button"
          aria-expanded={showManual}
          onclick={() => (showManual = !showManual)}
        >
          <Icon name={showManual ? 'chevronDown' : 'chevronRight'} size={12} />
          Enter {sourceKind === 'jira' ? 'issue key' : 'page ID'} manually
        </button>
      </div>

      {#if showManual}
        <div class="field">
          <label class="label" for="import-key">
            {sourceKind === 'jira' ? 'Issue key' : 'Page ID or URL'}
          </label>
          <input dir="auto"
            id="import-key"
            class="input"
            bind:value={manualKey}
            placeholder={sourceKind === 'jira' ? 'e.g. PROJ-123' : 'e.g. 123456789 or page URL'}
            spellcheck="false"
            autocomplete="off"
          />
        </div>
      {/if}

      <!-- Repo path (cwd) -->
      <div class="field">
        <label class="label" for="import-cwd">Repository path <span class="dim">(optional)</span></label>
        <PathField bind:value={cwd}>
          <input dir="ltr"
            id="import-cwd"
            class="input"
            bind:value={cwd}
            placeholder="/path/to/repo"
            spellcheck="false"
            autocomplete="off"
          />
        </PathField>
      </div>

      <!-- Watch toggle -->
      <label class="watch-row">
        <input type="checkbox" bind:checked={watchEnabled} />
        <span>Watch this story for changes</span>
      </label>

      {#if formError}
        <div class="field-error">{formError}</div>
      {/if}
    {/if}
  {/snippet}

  {#snippet footer()}
    <button class="btn ghost" onclick={onclose} disabled={submitting}>{importedStory ? 'Close' : 'Cancel'}</button>
    <button
      class="btn primary"
      onclick={submit}
      disabled={submitting || accountsLoading || accounts.length === 0 || !effectiveKey}
    >
      {#if importedStory && importedStory.key === effectiveKey}
        {submitting ? 'Opening…' : 'Open imported story'}
      {:else}
        {submitting ? 'Importing…' : 'Import'}
      {/if}
    </button>
  {/snippet}
</Modal>


<style>
  .no-accounts {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    padding: 12px 14px;
    background: color-mix(in srgb, var(--text-dim) 8%, transparent);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
  }
  /* A `<span>` label (no single control to point at) matches the global
     `.field > label` style. */
  .field > span.label {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .search-field {
    margin-bottom: 4px;
  }
  .dim {
    font-weight: 400;
    text-transform: none;
    letter-spacing: 0;
    font-size: var(--fs-xs);
  }
  .kind-row {
    display: flex;
    gap: 8px;
  }
  .kind-opt {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    cursor: pointer;
    color: var(--text-dim);
    transition: border-color var(--dur-fast), color var(--dur-fast), background var(--dur-fast);
    user-select: none;
  }
  .kind-opt input {
    display: none;
  }
  .kind-opt.active {
    border-color: var(--accent);
    color: var(--accent-text);
    background: var(--accent-soft);
  }
  .kind-opt:hover:not(.active) {
    border-color: var(--accent-line);
    color: var(--text);
  }
  /* Selected chip */
  .selected-chip {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 12px;
    margin-bottom: 10px;
    background: var(--accent-soft);
    border: 1px solid var(--accent-line);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
  }
  .selected-label {
    color: var(--text);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    flex: 1;
    min-width: 0;
  }
  .change-btn {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    color: var(--accent-text);
    background: transparent;
    border: none;
    cursor: pointer;
    padding: 0 4px;
    text-decoration: underline;
  }
  .change-btn:hover {
    opacity: 0.75;
  }
  /* Manual toggle */
  .manual-toggle-row {
    margin-bottom: 10px;
  }
  .manual-toggle {
    background: transparent;
    border: none;
    cursor: pointer;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    padding: 0;
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .manual-toggle:hover {
    color: var(--text);
  }
  .watch-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    color: var(--text);
    cursor: pointer;
    margin-bottom: 14px;
    user-select: none;
  }
  .field-error {
    font-size: var(--fs-s);
    color: var(--danger);
    margin-bottom: 8px;
    padding: 6px 10px;
    background: color-mix(in srgb, var(--danger) 10%, transparent);
    border-radius: var(--radius-s);
  }
  @media (pointer: coarse), (max-width: 640px) {
    .change-btn,
    .manual-toggle {
      min-height: var(--hit-min);
      padding: 4px 8px;
    }
  }
</style>
