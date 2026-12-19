<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import type { fileTreeFilter, ListDirectory, TreeNode, FolderLimit } from './fileTreeFilter.svelte';

  let { matches, list }: { matches: ReturnType<typeof fileTreeFilter>; list: ListDirectory } = $props();
  let extra = $state<{ parent: string; nodes: TreeNode[]; limit: FolderLimit }[]>([]);
  let error = $state('');
  let pending = $state(false);
  const limited = $derived(matches.partial.find(t => !extra.some(e => e.parent === t.path && !e.limit)));
  const results = $derived(new Map(extra.map(e => [e.parent, e.nodes])));

  // Search-only rows live for the duration of this partial listing. Keep
  // original nodes when the host also returns a previously loaded name.
  onMount(() => matches.attach({
    get limited() { return !!limited; },
    get busy() { return pending || !!error; },
    include(parent, nodes) {
      const more = results.get(parent);
      if (!more?.length) return nodes;
      const loaded = new Set(nodes.map(n => n.entry.path));
      return [...nodes, ...more.filter(n => !loaded.has(n.entry.path))];
    },
  }));

  const folder = $derived(limited?.path.split('/').filter(Boolean).at(-1) ?? limited?.path ?? '');
  let retry = $state(0);

  // Recompute only if the set of incomplete directories changes. Opening a
  // complete result directory shouldn't refetch or collapse the search.
  const scope = $derived(JSON.stringify(matches.partial.filter(t => t.limit === 'partial').map(t => t.path)));
  // LazyMount also forwards the selection when the reader opens a file.
  // Isolate the two values that belong to this request from those prop updates.
  const query = $derived(matches.active);
  const directoryReader = $derived(list);
  $effect(() => {
    void retry;
    const q = query;
    const read = directoryReader;
    const paths = scope;
    const dirs = untrack(() => matches.partial.filter(t => t.limit === 'partial'));
    extra = [];
    error = '';
    pending = !!q && paths !== '[]';
    if (!q || !dirs.length) return;
    const controller = new AbortController();
    const { signal } = controller;
    void (async () => {
      try {
        // One request at a time so expanding several large folders doesn't
        // exhaust the daemon's shared listing permits.
        for (const dir of dirs) {
          const listing = await untrack(() => read(dir.path, signal, q));
          if (signal.aborted) return;
          extra.push({
            parent: dir.path, limit: matches.folderLimit(listing),
            nodes: listing.entries.map(e => matches.makeNode(e, dir.depth)),
          });
        }
      } catch (e) {
        if (!signal.aborted) error = loadErrorText(e);
      } finally {
        if (!signal.aborted) pending = false;
      }
    })();
    return () => controller.abort();
  });
</script>

{#if error}
  <LoadState what="folder matches" error={error} empty variant="compact" onretry={() => retry++} />
{:else if matches.pending && limited}
  <div class="ft-limit" use:announceShown={'Searching folders…'}>Searching folders…</div>
{:else if limited}
  {@const note = limited.limit === 'legacy' ? 'The filter searches loaded entries only.' : 'Type a more specific name to search the whole folder.'}
  <div class="ft-limit" use:announceShown={`Some files in ${folder} may be missing. ${note}`} data-testid="file-tree-limit" title={limited.path}>
    Some files in <bdi dir="ltr">{folder}</bdi> may be missing. {note}
  </div>
{/if}

<style>
  .ft-limit { padding-block-start: var(--sp-1); color: var(--warning); font-size: var(--fs-xs); overflow-wrap: anywhere; }
</style>
