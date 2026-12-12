<script lang="ts">
  import type { Snippet } from 'svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { plural } from '../../lib/plural';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { threads } from './threadsStore.svelte';
  import { keepHistoryPosition } from './historyPosition';

  interface Props {
    view: string;
    count: number;
    shown: number;
    loaded: number;
    filtered: boolean;
    error: string | null;
    onload: (more?: boolean) => Promise<void>;
    children: Snippet;
  }
  let { view, count, shown, loaded, filtered, error, onload, children }: Props = $props();
  const expanded = $derived(threads.historyExpanded);
</script>

<div class="th-folds">
  <InboxFold label="History" ariaLabel="History and archived threads" {count} {expanded} testid="threads-history-toggle" ontoggle={() => threads.setHistoryExpanded(!expanded)}>
    {#if expanded && error && shown === 0}
      <LoadState what="archived threads" variant="compact" {error} empty onretry={() => void onload(ws.archivedLoaded)} />
    {:else}
      <div class="th-list" data-testid="threads-history-list" use:keepHistoryPosition={expanded ? view : null}>
        {#if expanded && shown === 0}
          {#if ws.archivedLoading}
            <LoadState what="archived threads" variant="compact" loading empty rows={2} />
          {:else}
            <EmptyState
              variant="panel"
              icon="archive"
              title={filtered ? `No matches in ${plural(loaded, 'loaded thread')}` : 'No threads in History'}
              body={filtered ? (ws.archivedHasMore ? 'Load older threads to search further back.' : undefined) : 'Threads you move to History or close appear here.'}
            />
          {/if}
        {:else}
          {@render children()}
        {/if}
        {#if expanded && error}
          <LoadState what="archived threads" variant="compact" {error} empty onretry={() => void onload(ws.archivedLoaded)} />
        {:else if expanded && ws.archivedHasMore}
          {#if filtered && shown > 0}
            <p class="th-history-scope">Searched {plural(loaded, 'loaded thread')}</p>
          {/if}
          <button
            type="button"
            class="btn small ghost th-more"
            data-testid="threads-history-load-more"
            disabled={ws.archivedLoading}
            onclick={() => void onload(true)}
          >
            {ws.archivedLoading ? 'Loading more…' : 'Load older threads'}
          </button>
        {/if}
      </div>
    {/if}
  </InboxFold>
</div>

<style>
  .th-folds { flex-shrink: 0; max-block-size: 40%; display: flex; flex-direction: column; padding-block: var(--sp-2); border-block-start: 1px solid var(--separator); }
  .th-folds :global(.if-group) { flex: 0 1 auto; min-block-size: 0; }
  .th-list { display: flex; flex-direction: column; gap: 2px; min-block-size: 0; overflow-y: auto; overflow-anchor: none; scrollbar-gutter: stable; }
  .th-history-scope { margin: 4px 8px 0; font-size: var(--fs-s); color: var(--text-dim); }
  .th-more { margin: 6px 8px; }
  @media (max-width: 640px) {
    .th-list > :global(.tsr-wrap:not(:last-child)) { border-block-end: 1px solid var(--separator); }
    .th-folds { max-block-size: 32%; }
  }
</style>
