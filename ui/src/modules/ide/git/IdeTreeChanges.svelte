<script lang="ts">
  import Modal from '../../../lib/components/Modal.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { placesUnder } from './ideTreeChangeMarks';
  import { goToFolderChanges, showDeletedChange } from './ideTreeChangeNav';
  import { changesInFolder, needsGitView, type TreeChange } from './ideTreeChanges';
  import { ideTreeChangeState } from './ideTreeChangeState.svelte';

  const { folder, onopen, onclose }: {
    folder: string;
    onopen: (path: string) => void;
    onclose: () => void;
  } = $props();
  const labels = { modified: 'Modified', added: 'Added', deleted: 'Deleted', renamed: 'Renamed', untracked: 'Untracked', conflicted: 'Conflicted' };
  const pageSize = 60;
  let query = $state('');
  let limit = $state(pageSize);
  const scope = $derived(changesInFolder(folder, ideTreeChangeState.repos));
  /** Folders Git names as a whole: no file list to filter, one click opens the first file. */
  const newFolders = $derived(placesUnder(ideTreeChangeState.index, folder).filter((p) => p.folder));
  const truncated = $derived(ideTreeChangeState.repos.some((r) => r.truncated && scope.repoIds.includes(r.id)));
  const stale = $derived(scope.repoIds.some((id) => git.statusErrorById[id]));
  const matches = $derived.by(() => {
    const text = query.trim().toLowerCase();
    return text ? scope.rows.filter(({ relative, change }) =>
      relative.toLowerCase().includes(text) || change.orig_path?.toLowerCase().includes(text),
    ) : scope.rows;
  });

  function choose(row: TreeChange): void {
    onclose();
    if (!needsGitView(row.change)) return onopen(row.absolute);
    void showDeletedChange(row.repoId, row.change.path, row.absolute);
  }
</script>

<Modal title="Changed files" width={620} {onclose}>
  <div class="folder mono" dir="ltr">{folder}</div>
  <input type="search" class="input" style:inline-size="100%" placeholder="Filter changed paths…" aria-label="Filter changed paths" dir="ltr" data-autofocus bind:value={query} oninput={() => (limit = pageSize)} />
  <div class="count" role="status" dir="auto">{matches.length} of {scope.rows.length} changed {scope.rows.length === 1 ? 'file' : 'files'}</div>
  {#if stale}<p dir="auto">Some Git updates failed. Showing the last available changes.</p>{/if}
  {#if truncated}<p dir="auto">Git limited the list of untracked files. Some may be missing.</p>{/if}
  {#each matches.slice(0, limit) as row (row.repoId + ':' + row.relative)}
    <button type="button" class="change" onclick={() => choose(row)}>
      <span class="path mono" dir="ltr">{row.relative}</span>
      <span class="action" dir="auto">{labels[row.change.kind]} · {needsGitView(row.change) ? 'Show in Git' : 'Open file'}</span>
      {#if row.change.orig_path}
        <span class="previous" dir="auto">From <bdi dir="ltr" class="mono">{row.change.orig_path}</bdi></span>
      {/if}
    </button>
  {:else}
    {#if scope.rows.length || !newFolders.length}<p dir="auto">{scope.rows.length ? 'No matching paths. Try a different name.' : 'No changes in this folder.'}</p>{/if}
  {/each}
  {#if !query.trim()}
    {#each newFolders as place (place.repoId + ':' + place.path)}
      <button type="button" class="change" onclick={() => { onclose(); void goToFolderChanges(place.key); }}>
        <span class="path mono" dir="ltr">{place.path}/</span>
        <span class="action" dir="auto">Untracked folder · Open first file</span>
      </button>
    {/each}
  {/if}
  {#if matches.length > limit}
    <button type="button" class="btn" onclick={() => (limit += pageSize)}>Show more files</button>
  {/if}
</Modal>

<style>
  .folder, .count, .previous { color: var(--text-dim); font-size: var(--fs-s); }
  .folder, .count { margin-block-end: 8px; overflow-wrap: anywhere; }
  .count { margin-block-start: 8px; }
  .change {
    display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 12px;
    inline-size: 100%; min-block-size: var(--hit-min); padding: 8px;
    background: transparent; border: none; border-block-start: 1px solid var(--border);
    color: var(--text); text-align: start; cursor: pointer; font-size: var(--fs-s);
  }
  .change:hover { background: var(--hover); }
  .path { flex: 1 1 16em; }
  .path, .previous { min-inline-size: 0; overflow-wrap: anywhere; white-space: pre-wrap; }
  .previous { flex-basis: 100%; }
  .action { color: var(--accent-text); }
</style>
