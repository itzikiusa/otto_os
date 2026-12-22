<script lang="ts">
  import { onDestroy } from 'svelte';
  import { plural } from '../../lib/plural';
  // Sync collections with a git repo connected to this workspace, as Postman
  // collection files under collections/. Pull imports them; Commit & push
  // exports every top-level collection. Outward-facing (a commit + push), so
  // the sheet says where it goes and what is written before the button.
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { api } from '../../lib/api/client';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import type { Repo } from '../../lib/api/types';

  interface Props { onclose: () => void }
  let { onclose }: Props = $props();

  let repos = $state.raw<Repo[]>([]);
  let loading = $state(true);
  let loadError = $state('');
  let repoId = $state('');
  let commitMsg = $state('Update API collections');
  let branch = $state('');
  let busy = $state(false);
  let pullError = $state('');

  const roots = $derived(apiClient.collections.filter((c) => (c.parent_id ?? null) === null));
  const repo = $derived(repos.find((r) => r.id === repoId) ?? null);

  let loadSeq = 0;
  let destroyed = false;
  onDestroy(() => {
    destroyed = true;
    ++loadSeq;
  });

  async function load(): Promise<void> {
    const wid = ws.currentId;
    if (!wid) return;
    const seq = ++loadSeq;
    loading = true;
    loadError = '';
    try {
      const fetched = await api.get<Repo[]>(`/workspaces/${encodeURIComponent(wid)}/repos`);
      if (destroyed || seq !== loadSeq || ws.currentId !== wid) return;
      repos = fetched;
      if (repos.length && !repoId) repoId = repos[0].id;
    } catch (e) {
      if (destroyed || seq !== loadSeq || ws.currentId !== wid) return;
      loadError = loadErrorText(e);
    } finally {
      if (!destroyed && seq === loadSeq && ws.currentId === wid) loading = false;
    }
  }
  $effect(() => { void load(); });

  async function pull(): Promise<void> {
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    if (busy || !repoId) return;
    const targetRepo = repoId;
    const targetWorkspaceId = apiClient.wsId?.() ?? undefined;
    busy = true;
    pullError = '';
    try {
      await apiClient.gitPullCollections(targetRepo, targetWorkspaceId);
      if (!isDestroyed()) onclose();
    } catch (e) {
      if (!isDestroyed()) pullError = loadErrorText(e);
    } finally {
      if (!isDestroyed()) busy = false;
    }
  }
  async function push(): Promise<void> {
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    if (busy || !repoId) return;
    const targetRepo = repoId;
    const targetWorkspaceId = apiClient.wsId?.() ?? undefined;
    busy = true;
    try {
      const ok = await apiClient.gitPushCollections(targetRepo, commitMsg, branch.trim() || null, targetWorkspaceId);
      if (ok && !isDestroyed()) onclose();
    } finally {
      if (!isDestroyed()) busy = false;
    }
  }
</script>

<Modal title="Sync collections with Git" width={500} {onclose}>
  {#if loading || loadError}
    <LoadState what="this workspace’s repositories" {loading} error={loadError} empty={true} onretry={load} />
  {:else if repos.length === 0}
    <p class="dim">No git repositories are connected to this workspace. Add one on the Git page, then come back.</p>
    <div><button class="btn" onclick={() => { onclose(); router.go('git'); }}>Open Git</button></div>
  {:else}
    <div class="field">
      <label for="git-repo">Repository</label>
      <select id="git-repo" class="input" bind:value={repoId}>
        {#each repos as r (r.id)}<option value={r.id}>{r.name} · {r.path}</option>{/each}
      </select>
    </div>
    <div class="field">
      <label for="git-msg">Commit message</label>
      <input dir="auto" id="git-msg" class="input" bind:value={commitMsg} />
    </div>
    <div class="field">
      <label for="git-branch">Branch (optional)</label>
      <input dir="ltr" id="git-branch" class="input mono" bind:value={branch} placeholder="api-collections-update" />
      <span class="hint">Push to a new branch to open a pull request from the Git page afterwards.</span>
    </div>
    <p class="summary">
      <strong>Commit &amp; push</strong> writes {plural(roots.length, 'collection file')}
      to <code>collections/</code> in <strong>{repo?.name}</strong>{branch.trim() ? ` on ${branch.trim()}` : ''} and pushes to its remote,
      where everyone with access to the repository can read them. Stored secrets are exported as <code>***</code>.
      <strong>Pull</strong> imports the collection files found there as new copies.
      Pulling again adds duplicates; existing collections are not replaced.
    </p>
  {/if}
  {#if pullError}
    <LoadState what="collection files" error={pullError} empty={true} onretry={pull} />
  {/if}
  {#snippet footer()}
    <button class="btn" onclick={onclose}>{repos.length > 0 ? 'Cancel' : 'Close'}</button>
    {#if repos.length > 0}
      <button class="btn" onclick={pull} disabled={busy || !repoId}><Icon name="download" size={13} />Pull</button>
      <button class="btn primary" onclick={push} disabled={busy || !repoId || roots.length === 0} title={roots.length === 0 ? 'No collections to push yet — save a request into a collection first' : undefined}>{busy ? 'Working…' : 'Commit & push'}</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .dim {
    margin: 0;
    color: var(--text-dim);
  }
  .summary {
    margin: 4px 0 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  code {
    font-family: var(--font-mono);
  }
</style>
