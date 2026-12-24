<script lang="ts">
  // A collection next to the code it was read from: how much of it is checked,
  // what needs a look, what the last update changed.
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { api, ApiError } from '../../../lib/api/client';
  import type { Id, RepoCollection } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import RepoChecks from './RepoChecks.svelte';
  import RepoGaps from './RepoGaps.svelte';
  import RepoLooks from './RepoLooks.svelte';
  import RepoSpecDialog from './RepoSpecDialog.svelte';
  import RepoTable from './RepoTable.svelte';
  import RepoTryDialog from './RepoTryDialog.svelte';
  import { repoBase, repoLinks } from './repoLinks.svelte';
  import { collectionLines, limitsText, needsLook, shortCommit } from './repoModel';

  interface Props { id: Id; onclose: () => void }
  let { id, onclose }: Props = $props();
  const uid = $props.id();

  const wid = $derived(apiClient.wsId());
  let data = $state.raw<RepoCollection | null>(null);
  let error = $state('');
  let missing = $state(false);
  let loading = $state(true);
  let busy = $state(false);
  let sheet = $state<'spec' | 'try' | null>(null);
  type Tab = 'look' | 'changed' | 'all';
  let chosen = $state<Tab | null>(null);

  let seq = 0;
  async function load(): Promise<void> {
    if (!wid) return;
    const mine = ++seq;
    loading = true;
    try {
      const got = await api.get<RepoCollection>(`${repoBase(wid)}/collections/${encodeURIComponent(id)}/repo`);
      if (mine !== seq) return;
      data = got;
      error = '';
      missing = false;
    } catch (e) {
      if (mine !== seq) return;
      missing = e instanceof ApiError && e.status === 404;
      error = missing ? '' : loadErrorText(e);
    } finally {
      if (mine === seq) loading = false;
    }
  }
  // Requests edited anywhere change "edited by you", so their list is followed
  // too; the cue is this collection's own updates and its agent.
  $effect(() => {
    void apiClient.requests;
    void load();
  });
  useResourceSync({ kinds: ['api_repo'], refetch: load });

  const rows = $derived(data?.operations ?? []);
  const looks = $derived(rows.filter(needsLook));
  const changed = $derived(rows.filter((r) => r.last_change));
  const lookCount = $derived(looks.length + (data?.report.needs_look.length ?? 0));
  const tab = $derived<Tab>(chosen ?? (lookCount ? 'look' : 'all'));
  const news = $derived(!!data?.commit_now && data.commit_now !== data.commit);
  const lines = $derived(data ? collectionLines(data) : []);

  async function update(): Promise<void> {
    if (busy) return;
    busy = true;
    try { await repoLinks.update(id); } finally { busy = false; }
  }
</script>

<div class="view">
  {#if missing}
    <EmptyState icon="branch" title="Not made from a repository" body="This collection has no repository to compare with."
      actionLabel="Back to requests" actionKind="secondary" onaction={onclose} />
  {:else}
    <LoadState what="the repository view" {loading} {error} empty={!data} onretry={() => void load()}>
      {#if data}
        <header>
          <div class="who">
            <h2 class="ellipsis" dir="auto">{data.collection_name}</h2>
            <p>
              {#if data.branch}From <strong>{data.branch}</strong>{:else}Read from the folder{/if}{#if data.commit}{' '}at <code>{shortCommit(data.commit)}</code>{/if}, <RelTime iso={data.updated_at} />. {rows.length - looks.length} of {rows.length} requests checked against the code.
            </p>
            <p>{limitsText(lookCount)}</p>
            {#if news}<p class="news">The folder is now at <code>{shortCommit(data.commit_now)}</code>.</p>{/if}
          </div>
          <div class="acts">
            <button class="btn ghost" onclick={() => (sheet = 'spec')}>OpenAPI file</button>
            {#if apiClient.home.canEdit}
              <button class="btn" onclick={() => (sheet = 'try')}>Try…</button>
              <button class="btn" class:primary={news} onclick={() => void update()} disabled={busy}>{busy ? 'Starting…' : 'Update from repo'}</button>
            {/if}
          </div>
        </header>
        <RepoChecks {lines} />
        <RepoGaps {data} onchanged={() => void load()} />
        <Tabs label="Requests" value={tab} onchange={(t) => (chosen = t)} idBase={uid} tabs={[
          { id: 'look', label: 'Needs a look', count: lookCount },
          { id: 'changed', label: 'Changed', count: changed.length },
          { id: 'all', label: 'All', count: rows.length },
        ]} />
        <div class="rows" role="tabpanel" id="{uid}-panel-{tab}" aria-labelledby="{uid}-tab-{tab}">
          {#if tab === 'look'}
            <RepoLooks looks={data.report.needs_look} root={data.root_path} />
            {#if looks.length}<RepoTable rows={looks} root={data.root_path} />{:else if !lookCount}<p class="none">Nothing needs a look.</p>{/if}
          {:else if tab === 'changed'}
            {#if changed.length}<RepoTable rows={changed} root={data.root_path} />{:else}<p class="none">The last update changed nothing.</p>{/if}
          {:else}
            {#if rows.length}<RepoTable {rows} root={data.root_path} />{:else}<p class="none">No route was found in this folder.</p>{/if}
          {/if}
        </div>
      {/if}
    </LoadState>
  {/if}
</div>

{#if data && sheet === 'spec'}
  <RepoSpecDialog {id} name={data.collection_name} onclose={() => (sheet = null)} />
{:else if data && sheet === 'try'}
  <RepoTryDialog {id} environmentId={data.environment_id} onclose={() => (sheet = null)} />
{/if}

<style>
  .view { container: repo-view / inline-size; flex: 1; min-block-size: 0; overflow-y: auto; padding: 14px 16px 24px; background: var(--surface); }
  header { display: flex; gap: 12px; align-items: flex-start; margin-block-end: 12px; }
  .who { flex: 1; min-inline-size: 0; }
  h2 { margin: 0; font-size: var(--fs-l); font-weight: 600; }
  header p { margin: 4px 0 0; font-size: var(--fs-s); color: var(--text-dim); line-height: 1.5; }
  header .news { color: var(--text); }
  code { font-family: var(--font-mono); font-size: var(--fs-s); }
  .acts { display: flex; gap: 8px; flex-wrap: wrap; }
  /* The switch starts where the text and the table do. */
  .view :global(.otabs) { padding-inline: 0; }
  .rows { margin-block-start: 8px; border: 1px solid var(--border); border-radius: var(--radius-m); overflow: hidden; }
  .none { padding: 16px 12px; margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  @container repo-view (max-width: 620px) { header { flex-direction: column; } }
  @media (max-width: 640px), (pointer: coarse) { .acts button { min-block-size: 44px; } }
</style>
