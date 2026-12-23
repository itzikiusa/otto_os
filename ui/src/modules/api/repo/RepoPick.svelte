<script lang="ts">
  // Which repository: one Otto knows, or a folder on the computer Otto runs on.
  // Readings that are still going, or wait for a review, come first.
  import { onDestroy } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import PathField from '../../../lib/components/PathField.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { api } from '../../../lib/api/client';
  import type { Id, Repo, StartRepoJobReq } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { repoLinks } from './repoLinks.svelte';
  import { isOver, readLine, STAGES } from './repoModel';

  interface Props { busy: boolean; onstart: (req: StartRepoJobReq) => void; onshow: (id: Id) => void }
  let { busy, onstart, onshow }: Props = $props();
  const uid = $props.id();

  type Way = 'repo' | 'folder';
  let way = $state<Way>('repo');
  let repos = $state.raw<Repo[]>([]);
  let loading = $state(true);
  let error = $state('');
  let repoId = $state('');
  let path = $state('');
  let gone = false;
  onDestroy(() => (gone = true));

  async function load(): Promise<void> {
    loading = true;
    error = '';
    try {
      const got = await api.get<Repo[]>('/git/repos');
      if (gone) return;
      repos = got.toSorted((a, b) => a.name.localeCompare(b.name));
      repoId ||= repos[0]?.id ?? '';
    } catch (e) {
      if (!gone) error = loadErrorText(e);
    } finally {
      if (!gone) loading = false;
    }
  }
  void load();

  const canEdit = $derived(apiClient.home.canEdit);
  const open = $derived(repoLinks.jobs.filter((j) => !isOver(j.stage) || j.stage === 'ready'));
  const ready = $derived(canEdit && !busy && (way === 'repo' ? !!repoId : !!path.trim()));
  function go(): void {
    if (ready) onstart(way === 'repo' ? { repo_id: repoId } : { path: path.trim() });
  }
</script>

{#if open.length}
  <ul class="open" aria-label="Your readings">
    {#each open as job (job.id)}
      <li>
        <Icon name="branch" size={14} />
        <span class="ellipsis name" title={job.root_path}>{job.name}</span>
        <span class="dim">{job.stage === 'ready' ? 'Ready to review' : (readLine(job) ?? STAGES.find((s) => s.id === job.stage)?.label ?? '')}</span>
        <button class="btn small" onclick={() => onshow(job.id)}>{job.stage === 'ready' ? 'Review' : 'Show'}</button>
      </li>
    {/each}
  </ul>
{/if}

<p class="lead">Otto reads the code and makes a collection with folders, parameters, logins, example bodies and a full OpenAPI document. No request is sent.</p>
<div class="switch"><Tabs size="s" label="Read from" tabs={[{ id: 'repo', label: 'Repository' }, { id: 'folder', label: 'Folder' }]} value={way} onchange={(id) => (way = id)} idBase={uid} /></div>
<div role="tabpanel" id="{uid}-panel-{way}" aria-labelledby="{uid}-tab-{way}">
  <form class="pick" onsubmit={(e) => { e.preventDefault(); go(); }}>
    {#if way === 'folder'}
      <div class="field">
        <label for="{uid}-path">Folder</label>
        <PathField bind:value={path} disabled={busy}>
          <input id="{uid}-path" class="input mono" dir="ltr" bind:value={path} placeholder="~/projects/orders" spellcheck="false" autocomplete="off" disabled={busy} />
        </PathField>
        <span class="hint">A folder on the computer Otto runs on.</span>
      </div>
    {:else if loading || error}
      <LoadState what="your repositories" {loading} {error} empty rows={2} onretry={() => void load()} />
    {:else if repos.length === 0}
      <p class="lead">Otto knows no repository yet. Choose a folder instead, or add a repository on the Git page.</p>
    {:else}
      <div class="field">
        <label for="{uid}-repo">Repository</label>
        <select id="{uid}-repo" class="input" bind:value={repoId} disabled={busy}>
          {#each repos as r (r.id)}<option value={r.id}>{r.name} · {r.path}</option>{/each}
        </select>
      </div>
    {/if}
    {#if !canEdit}<p class="lead dim">You have viewer access, so you can’t add collections.</p>{/if}
    <button type="submit" class="btn primary" disabled={!ready}>{busy ? 'Starting…' : 'Read it'}</button>
  </form>
</div>

<style>
  .lead { margin: 0 0 10px; font-size: var(--fs-m); line-height: 1.5; }
  .dim { color: var(--text-dim); }
  .switch :global(.otabs) { padding-inline: 0; }
  .pick { display: flex; flex-direction: column; gap: 10px; padding-block-start: 10px; }
  .pick > button { align-self: flex-start; }
  @media (max-width: 640px), (pointer: coarse) { .pick :is(:global(input), select, button), .open button { min-block-size: 44px; } }
  .open { list-style: none; margin: 0 0 12px; padding: 0; border: 1px solid var(--border); border-radius: var(--radius-m); }
  .open li { display: flex; align-items: center; gap: 8px; padding: 6px 10px; font-size: var(--fs-s); }
  .open li + li { border-block-start: 1px solid var(--separator); }
  .name { flex: 1; min-inline-size: 0; font-weight: 500; }
</style>
