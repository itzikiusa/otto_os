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
  import { planGitUpdate, type GitUpdatePlan, type Resolutions } from './gitCollectionUpdate';
  import { announceShown } from '../../lib/announce.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { ApiCollection, ApiRequest, Repo } from '../../lib/api/types';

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

  let mode = $state<'update' | 'copy' | 'push'>('update');
  let plan = $state.raw<GitUpdatePlan | null>(null);
  let choices = $state<Resolutions>({});
  const unresolved = $derived(plan?.rows.flatMap(row => row.conflicts).filter(c => !choices[c.key]).length ?? 0);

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
      if (!repos.some(r => r.id === repoId)) repoId = repos[0]?.id ?? '';
    } catch (e) {
      if (destroyed || seq !== loadSeq || ws.currentId !== wid) return;
      loadError = loadErrorText(e);
    } finally {
      if (!destroyed && seq === loadSeq && ws.currentId === wid) loading = false;
    }
  }
  $effect(() => { void load(); });
  $effect(() => {
    void mode;
    void repoId;
    void ws.currentId;
    plan = null;
    choices = {};
    pullError = '';
  });

  async function snapshot() {
    const base = apiClient.base();
    if (!base) throw new Error('Choose a workspace and try again.');
    const [collections, requests] = await Promise.all([
      api.get<ApiCollection[]>(base + '/collections', undefined, { noDedupe: true }),
      api.get<ApiRequest[]>(base + '/requests', undefined, { noDedupe: true }),
    ]);
    return { collections, requests };
  }

  async function update(): Promise<void> {
    const target = repoId;
    const home = apiClient.wsId();
    if (!target || !home || busy || !apiClient.home.canEdit) return;
    busy = true;
    pullError = '';
    try {
      if (plan) {
        if (plan.repo !== target || plan.workspace !== home) throw new Error('Review the repository again.');
        await plan.apply(apiClient, choices, await snapshot());
        const changed = plan.rows.filter(row => row.action === 'Create' || row.changes.length || row.conflicts.some(c => choices[c.key] === 'remote'));
        if (changed.length) toasts.success('Git update applied', plural(changed.length, 'item') + ' changed');
        else toasts.info('Collections unchanged', 'No changes needed.');
        if (!destroyed) onclose();
      } else {
        const files = await apiClient.sync.gitReadCollections(target);
        const next = await planGitUpdate(home, target, files, await snapshot());
        if (!destroyed && target === repoId && home === apiClient.wsId()) plan = next;
      }
    } catch (e) {
      plan = null;
      choices = {};
      pullError = loadErrorText(e);
    } finally {
      if (!destroyed) busy = false;
    }
  }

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

<Modal title="Sync collections with Git" width={540} dismissable={!busy} {onclose}>
  {#if loading || loadError}
    <LoadState what="this workspace’s repositories" {loading} error={loadError} empty={true} onretry={load} />
  {:else if repos.length === 0}
    <p class="dim">No git repositories are connected to this workspace. Add one on the Git page, then come back.</p>
  {:else}
    <div class="field">
      <label for="git-repo">Repository</label>
      <select id="git-repo" class="input" disabled={busy} bind:value={repoId}>
        {#each repos as r (r.id)}<option value={r.id}>{r.name}</option>{/each}
      </select>
    </div>
    <div class="field">
      <label for="git-mode">Action</label>
      <select id="git-mode" class="input" disabled={busy} bind:value={mode}>
        <option value="update">Update collections</option>
        <option value="copy">Import as new copies</option>
        <option value="push">Commit and push</option>
      </select>
    </div>
    {#if mode === 'update'}
      {#if plan}
        <p class="summary" use:announceShown={'Collection preview ready'}>
          {plan.rows.length ? plural(plan.rows.length, 'item') + ' reviewed.' : 'No collection requests found.'}
          Existing folders, local moves and secret bindings stay in place.
        </p>
        {#each plan.warnings as warning}<p class="summary">{warning}</p>{/each}
        <div class="review">
          {#each plan.rows as row}
            <div class="entry">
              <strong>{row.action}</strong> · {row.label}
              {#if row.changes.length}<p class="summary">From Git · {row.changes.join(', ')}</p>{/if}
              {#if row.protected}<p class="summary">Credential fields kept locally.</p>{/if}
              {#each row.conflicts as conflict}
                <label class="resolution">
                  {conflict.field} differs
                  {#if conflict.local !== conflict.remote}
                    <span class="versions">Local · {conflict.local}<br />Git · {conflict.remote}</span>
                  {/if}
                  <select class="input" disabled={busy} bind:value={choices[conflict.key]}>
                    <option value="">Choose a version…</option>
                    <option value="local">Keep local</option>
                    <option value="remote">Use Git</option>
                  </select>
                </label>
              {/each}
            </div>
          {/each}
        </div>
        {#if unresolved}<p class="summary">Resolve {plural(unresolved, 'conflict')} to continue.</p>{/if}
      {:else}
        <p class="summary">Pull <strong>{repo?.name}</strong> and review files in <code>collections/</code> before changing saved requests. If Git cannot pull, the preview uses the local checkout. Matching IDs are tracked on this device.</p>
      {/if}
    {:else if mode === 'copy'}
      <p class="summary">Pull <strong>{repo?.name}</strong> and import each file as a new collection. Repeating this creates duplicates.</p>
    {:else}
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
      where everyone with access to the repository can read them. Keychain values are omitted. Check bodies, URLs and scripts for sensitive data first.
    </p>
    {/if}
  {/if}
  {#if pullError}
    <LoadState what="collection files" error={pullError} empty={true} onretry={mode === 'update' ? update : pull} />
  {/if}
  {#snippet footer()}
    <button class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    {#if repos.length > 0 && !loading && !loadError}
      {#if mode === 'update'}
        <button class="btn primary" onclick={update} disabled={busy || !repoId || !apiClient.home.canEdit || unresolved > 0 || plan?.rows.length === 0}>
          {busy ? 'Working…' : plan ? 'Apply updates' : 'Pull and preview'}
        </button>
      {:else if mode === 'copy'}
        <button class="btn primary" onclick={pull} disabled={busy || !repoId || !apiClient.home.canEdit}><Icon name="download" size={13} />Pull copies</button>
      {:else}
      <button class="btn primary" onclick={push} disabled={busy || !repoId || roots.length === 0} title={roots.length === 0 ? 'No collections to push yet — save a request into a collection first' : undefined}>{busy ? 'Working…' : 'Commit & push'}</button>
      {/if}
    {/if}
  {/snippet}
</Modal>

<style>
  .review { max-height: 36dvh; overflow: auto; font-size: var(--fs-s); }
  .entry { padding-block: 8px; border-block-end: 1px solid var(--border); overflow-wrap: anywhere; }
  .resolution { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin-block-start: 6px; }
  .versions { flex-basis: 100%; color: var(--text-dim); }
  .resolution select { width: auto; max-width: 100%; }
  @media (max-width: 640px) { select { min-height: 36px; } }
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
