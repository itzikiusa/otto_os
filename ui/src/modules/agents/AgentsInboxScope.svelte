<script lang="ts">
  // Above the Agents list: which workspaces it shows, and how many of its
  // sessions need you or are working. A count is also a filter. Both keep
  // their space at zero, so a row below never shifts.
  import { ws } from '../../lib/stores/workspace.svelte';

  type StatusFilter = 'needs' | 'working';
  let { counts, filter, onfilter }: {
    counts: Record<StatusFilter, number>;
    filter: StatusFilter | null;
    onfilter: (next: StatusFilter | null) => void;
  } = $props();
  const FILTERS: readonly { key: StatusFilter; label: string; title: string }[] = [
    { key: 'needs', label: 'needs you', title: 'Show only sessions that need you' },
    { key: 'working', label: 'working', title: 'Show only working sessions' },
  ];
</script>

<div class="scope">
  {#if ws.current && ws.workspaces.length > 1}
    <div class="segmented" role="group" aria-label="Workspaces shown" data-testid="agents-scope">
      <button type="button" aria-pressed={ws.allWorkspaces} onclick={() => ws.setAllWorkspaces(true)}>All workspaces</button>
      <button type="button" class="ellipsis" dir="auto" title="Only {ws.current.name}" aria-pressed={!ws.allWorkspaces} onclick={() => ws.setAllWorkspaces(false)}>{ws.current.name}</button>
    </div>
  {/if}
  <div class="counts" role="group" aria-label="Filter by status">
    {#each FILTERS as f (f.key)}
      <button type="button" class="btn small num ai-count" class:on={filter === f.key} aria-pressed={filter === f.key} title={f.title} data-testid="agents-count-{f.key}" onclick={() => onfilter(filter === f.key ? null : f.key)}>
        <span class="n {f.key}" class:some={counts[f.key] > 0}>{counts[f.key]}</span> {f.label}
      </button>
    {/each}
  </div>
</div>

<style>
  .scope {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding-block-start: var(--sp-3);
  }
  .segmented { display: flex; }
  .segmented > button { flex: 1 1 auto; min-inline-size: 0; }
  .segmented > button:first-child { flex: 1 0 auto; }
  .counts { display: flex; gap: var(--sp-2); }
  .ai-count { flex: 1 1 0; min-inline-size: 0; justify-content: center; }
  .ai-count.on { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .n { color: var(--text-dim); }
  .n.some { color: var(--text); font-weight: 600; }
  .n.needs.some { color: var(--warning); }
  @media (pointer: coarse) {
    .segmented > button, .ai-count { min-block-size: 44px; }
  }
</style>
