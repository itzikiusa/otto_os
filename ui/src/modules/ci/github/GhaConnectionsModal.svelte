<script lang="ts">
  // The CI/CD page's connections dialog for its GitHub Actions provider
  // (../providers.ts; docs/features/ci.md): a connection is one of the
  // person's own GitHub accounts (Settings ▸ Git accounts — no new token) and
  // the repositories to show. Each person sees only their own connections.
  // Repositories come from the account's list (search), or typed as
  // owner/name. The production words mark the deployment environments whose
  // approval asks for the workflow's name to be typed.
  import { untrack } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { router } from '../../../lib/router.svelte';
  import { ghaApi } from '../../../lib/api/gha';
  import type { GhaConnection, GitAccount, RemoteRepoSummary } from '../../../lib/api/types';

  interface Props {
    connections: GhaConnection[];
    startAdding?: boolean;
    editId?: string;
    onchange: () => void;
    onclose: () => void;
  }
  let { connections, startAdding = false, editId, onchange, onclose }: Props = $props();

  const canEdit = $derived(auth.can('ci', 'edit'));
  const REPO_RE = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;

  let editing = $state.raw<GhaConnection | 'new' | null>(null);
  let accountId = $state('');
  let name = $state('');
  let repos = $state.raw<string[]>([]);
  let prodPattern = $state('prod');
  let busy = $state(false);
  let error = $state('');

  let accounts = $state.raw<GitAccount[] | null>(null);
  let accountsError = $state('');
  let accountRev = 0;
  async function loadAccounts(): Promise<void> {
    const rev = ++accountRev;
    accountsError = '';
    try {
      const list = await ghaApi.accounts();
      if (rev !== accountRev) return;
      accounts = list;
      if (editing === 'new' && !accountId && accounts.length) accountId = accounts[0].id;
      if (accountId && !accounts.some(a => a.id === accountId)) accountId = '';
      find();
    } catch (e) {
      if (rev === accountRev) accountsError = loadErrorText(e);
    }
  }

  // The account's repositories, searched as the person types (debounced).
  let query = $state('');
  let found = $state.raw<RemoteRepoSummary[]>([]);
  const repoSet = $derived(new Set(repos));
  const unpickedFound = $derived(found.filter((f) => !repoSet.has(f.full_name)));
  let finding = $state(false);
  let findError = $state('');
  let findTimer: ReturnType<typeof setTimeout> | undefined;
  let findRev = 0;
  // otto-git lists an account's repositories under its namespace only.
  const noNamespace = $derived(!accounts?.find((a) => a.id === accountId)?.namespace);
  function find(): void {
    clearTimeout(findTimer);
    const rev = ++findRev;
    found = [];
    findError = '';
    finding = true;
    findTimer = setTimeout(async () => {
      if (!accountId || noNamespace) { finding = false; return; }
      try {
        const list = await ghaApi.remoteRepos(accountId, query.trim());
        if (rev === findRev) found = list;
      } catch (e) {
        if (rev === findRev) findError = loadErrorText(e);
      } finally {
        if (rev === findRev) finding = false;
      }
    }, 300);
  }
  $effect(() => () => { accountRev++; findRev++; clearTimeout(findTimer); });

  function openForm(c: GhaConnection | 'new'): void {
    editing = c;
    error = '';
    name = c === 'new' ? '' : c.name;
    repos = c === 'new' ? [] : [...c.repos];
    prodPattern = c === 'new' ? 'prod' : c.prod_pattern;
    accountId = c === 'new' ? (accounts?.[0]?.id ?? '') : c.account_missing ? '' : c.account_id;
    query = '';
    found = [];
    findRev++;
    clearTimeout(findTimer);
    accounts = null;
    void loadAccounts();
  }
  untrack(() => {
    if (!canEdit) return;
    const target = connections.find(c => c.id === editId);
    if (target) openForm(target);
    else if (startAdding) openForm('new');
  });

  const typed = $derived(query.trim());
  const canType = $derived(REPO_RE.test(typed) && !repos.includes(typed));
  const toggleRepo = (r: string) => (repos = repos.includes(r) ? repos.filter((x) => x !== r) : [...repos, r]);
  const canSave = $derived(!busy && !accountsError && !!accounts?.some(a => a.id === accountId) && repos.length > 0 && repos.length <= 50);

  async function save(): Promise<void> {
    if (busy) return;
    busy = true;
    error = '';
    try {
      const body = { account_id: accountId, repos, prod_pattern: prodPattern.trim() || 'prod', ...(name.trim() ? { name: name.trim() } : {}) };
      const saved = editing === 'new' ? await ghaApi.createConnection(body) : await ghaApi.updateConnection((editing as GhaConnection).id, body);
      toasts.success(editing === 'new' ? 'Connection added' : 'Connection saved', saved.name);
      editing = null;
      onchange();
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }

  const removingIds = new Set<string>();
  async function remove(c: GhaConnection): Promise<void> {
    if (removingIds.has(c.id)) return;
    removingIds.add(c.id);
    try {
      const ok = await confirmer.ask(`Remove “${c.name}”? Otto stops showing its repositories here and forgets its pins. The git account and its token stay; nothing changes on GitHub.`, {
        title: 'Remove connection',
        confirmLabel: 'Remove',
        danger: true,
      });
      if (!ok) return;
      await ghaApi.deleteConnection(c.id);
      toasts.success('Connection removed', c.name);
      onchange();
    } catch (e) {
      toasts.error('Couldn’t remove the connection', loadErrorText(e));
    } finally {
      removingIds.delete(c.id);
    }
  }
</script>

<Modal title={editing === null ? 'GitHub Actions connections' : editing === 'new' ? 'Add GitHub Actions connection' : 'Edit connection'} width={600} dismissable={!busy} {onclose}>
  <div class="gc" data-testid="gha-connections">
    {#if editing === null}
      {#if connections.length === 0}
        <EmptyState icon="play" title="No GitHub Actions connection yet" body="Pick one of your GitHub accounts and the repositories whose workflows you want here." actionLabel={canEdit ? 'Add connection' : undefined} onaction={canEdit ? () => openForm('new') : undefined} />
      {:else}
        <ul class="list" aria-label="Connections">
          {#each connections as c (c.id)}
            <li class="gc-row" data-testid="gha-connection-row">
              <div class="head">
                <span class="name">{c.name}</span>
                <span class="spacer"></span>
                {#if canEdit}
                  <button type="button" class="btn ghost icon" aria-label="Edit {c.name}" title="Edit" onclick={() => openForm(c)}><Icon name="edit" size={13} /></button>
                  <button type="button" class="btn ghost icon" aria-label="Remove {c.name}" title="Remove" onclick={() => void remove(c)}><Icon name="trash" size={13} /></button>
                {/if}
              </div>
              <div class="meta">{c.account_label} · {c.account_login} · {c.repos.length === 1 ? c.repos[0] : `${c.repos.length} repositories`}</div>
              {#if c.account_missing}<p class="hint danger">Its git account was removed. Pick another account, or remove this connection.</p>{/if}
            </li>
          {/each}
        </ul>
      {/if}
    {:else if accountsError}
      <LoadState variant="compact" what="your GitHub accounts" error={accountsError} onretry={() => void loadAccounts()} empty />
    {:else if !accounts}
      <LoadState variant="compact" what="your GitHub accounts" loading empty rows={3} />
    {:else if accounts.length === 0}
      <EmptyState icon="play" title="No GitHub account yet" body="Add your GitHub account in Settings ▸ Git accounts first; Otto uses its token for GitHub Actions too." actionLabel="Open Git accounts" actionKind="secondary" onaction={() => { onclose(); router.go('settings/git-accounts'); }} />
    {:else}
      <p class="hint">Only you see and use this connection: it acts with your own GitHub account. Actions (Run workflow, Re-run, Cancel, approvals) are sent as that account.</p>
      <div class="field">
        <label for="gc-account">GitHub account</label>
        <select id="gc-account" class="input" bind:value={accountId} onchange={find}>
          {#if !accountId}<option value="" disabled>Choose a GitHub account</option>{/if}
          {#each accounts as a (a.id)}<option value={a.id}>{a.label} · {a.username}</option>{/each}
        </select>
      </div>
      <div class="field">
        <label for="gc-name">Name</label>
        <input id="gc-name" class="input" dir="auto" bind:value={name} placeholder="Defaults to the account’s label" />
      </div>
      <div class="field">
        <label for="gc-find">Repositories <span class="hint">(up to 50)</span></label>
        {#if repos.length}
          <ul class="found picked" aria-label="Chosen repositories">
            {#each repos as r (r)}
              <li><label class="check"><input type="checkbox" checked onchange={() => toggleRepo(r)} /><span class="mono" dir="ltr">{r}</span></label></li>
            {/each}
          </ul>
        {/if}
        <input id="gc-find" class="input mono" dir="ltr" type="search" bind:value={query} oninput={find} placeholder="Search or type owner/name" autocapitalize="off" spellcheck={false} data-testid="gha-repo-find" />
        {#if canType}<button type="button" class="btn small add" onclick={() => { repos = [...repos, typed]; query = ''; find(); }}>Add {typed}</button>{/if}
        {#if noNamespace}
          <p class="hint">Type each repository as owner/name. To pick from this account’s repositories, set its namespace in Settings ▸ Git accounts.</p>
        {:else if findError}
          <LoadState variant="compact" what="the repositories" error={findError} onretry={find} empty />
        {:else}
          <ul class="found" aria-label="Repositories of the account" aria-busy={finding}>
            {#each unpickedFound as r (r.full_name)}
              <li><label class="check"><input type="checkbox" checked={false} onchange={() => toggleRepo(r.full_name)} /><span class="mono" dir="ltr">{r.full_name}</span>{#if r.private}<span class="hint">private</span>{/if}</label></li>
            {:else}
              <li class="hint">{finding ? 'Searching…' : 'No repository matches.'}</li>
            {/each}
          </ul>
        {/if}
      </div>
      <div class="field">
        <label for="gc-prod">Production environments</label>
        <input id="gc-prod" class="input mono" dir="ltr" bind:value={prodPattern} placeholder="prod" />
        <span class="hint">Words, comma-separated: approving a deployment to an environment whose name contains one asks you to type the workflow’s name.</span>
      </div>
      {#if error}<div class="err" use:announceShown={{ text: error, assertive: true }}>{error}</div>{/if}
    {/if}
  </div>

  {#snippet footer()}
    {#if editing === null}
      <span class="spacer"></span>
      <button type="button" class="btn" onclick={onclose}>Done</button>
      {#if canEdit && connections.length > 0}<button type="button" class="btn primary" onclick={() => openForm('new')}>Add connection</button>{/if}
    {:else}
      <button type="button" class="btn ghost" disabled={busy} onclick={() => (editing = null)}>Back</button>
      <span class="spacer"></span>
      <button type="button" class="btn primary" disabled={!canSave} title={busy || canSave ? undefined : repos.length === 0 ? 'Choose at least one repository' : repos.length > 50 ? 'Up to 50 repositories per connection' : 'Choose a GitHub account first'} onclick={() => void save()} data-testid="gha-save">{busy ? 'Saving…' : 'Save'}</button>
    {/if}
  {/snippet}
</Modal>

<style>
  /* The form spaces its fields itself. */
  .field {
    margin: 0;
  }
  .gc {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .list,
  .found {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-block-size: min(360px, 45vh);
    overflow-y: auto;
  }
  .found {
    gap: 0;
    max-block-size: min(240px, 35vh);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 4px 8px;
  }
  .gc-row {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
  }
  .name {
    font-weight: 500;
    font-size: var(--fs-m);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .picked {
    max-block-size: min(160px, 25vh);
  }
  .add {
    align-self: flex-start;
  }
  .check {
    display: flex;
    gap: 8px;
    align-items: center;
    min-block-size: 32px;
    font-size: var(--fs-s);
  }
  @media (pointer: coarse) {
    .check {
      min-block-size: 44px;
    }
  }
  .hint {
    font-size: var(--fs-s);
    color: var(--text-dim);
    margin: 0;
  }
  .hint.danger,
  .err {
    color: var(--danger);
  }
  .err {
    font-size: var(--fs-s);
    white-space: pre-wrap;
  }
  .spacer {
    flex: 1;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
