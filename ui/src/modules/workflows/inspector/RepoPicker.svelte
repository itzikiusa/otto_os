<script lang="ts">
  // A node's `repo_id` param as a picker over the workspace's repositories (it
  // used to be a free-text "Repo ID" to copy from the Git tab). A value that
  // isn't in the list — another workspace's repo, or a stale id — stays
  // selectable so opening the node never silently rewrites it.
  import { untrack } from 'svelte';
  import SearchSelect from '../../../lib/pick/SearchSelect.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { WorkflowNode } from '../../../lib/api/types';
  import type { InspectorOptions } from './options.svelte';
  import { paramStr, type SetParam } from './util';

  let { id, emptyLabel, node, set, wsId, pickers }: {
    id: string; emptyLabel: string; node: WorkflowNode; set: SetParam; wsId: string; pickers: InspectorOptions;
  } = $props();
  // Fetched once per workspace, only when a node with a repo picker is open.
  $effect(() => {
    const w = wsId;
    untrack(() => pickers.repos.ensure(w));
  });
  const value = $derived(paramStr(node, 'repo_id'));
  const repos = $derived(pickers.repos.rows(wsId) ?? []);
  const loading = $derived(pickers.repos.loading(wsId));
  const error = $derived(pickers.repos.error(wsId));
</script>

<SearchSelect {id} {value} disabled={loading && repos.length === 0} noun="repositories" missing={error ? 'couldn’t load repositories' : pickers.repos.rows(wsId) ? 'not in this workspace' : 'loading repositories…'}
  empty={loading && repos.length === 0 ? 'Loading repositories…' : emptyLabel}
  options={repos.map((r) => ({ value: r.id, label: r.name, title: r.path }))} onchange={(v) => set('repo_id', v)} />
{#if error}
  <LoadState what="repositories" variant="compact" {error} empty onretry={() => pickers.repos.retry(wsId)} />
{/if}
