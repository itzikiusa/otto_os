<script lang="ts" module>
  export type SessionStatusFilter = 'needs' | 'working';
</script>

<script lang="ts">
  // Above the Agents and Threads lists: how many need you or are working. A
  // count is also a filter. Both keep their space at zero, so a row below
  // never shifts.
  interface Props {
    counts: Record<SessionStatusFilter, number>;
    filter: SessionStatusFilter | null;
    onfilter: (next: SessionStatusFilter | null) => void;
    /** "sessions" / "threads", for the tooltips. */
    noun: string;
    testids: Record<SessionStatusFilter, string>;
  }
  let { counts, filter, onfilter, noun, testids }: Props = $props();
  const FILTERS: readonly { key: SessionStatusFilter; label: string; which: (noun: string) => string }[] = [
    { key: 'needs', label: 'needs you', which: (n) => `${n} that need you` },
    { key: 'working', label: 'working', which: (n) => `working ${n}` },
  ];
</script>

<div class="counts" role="group" aria-label="Filter by status">
  {#each FILTERS as f (f.key)}
    <button type="button" class="btn small num count" class:on={filter === f.key} aria-pressed={filter === f.key} title="Show only {f.which(noun)}" data-testid={testids[f.key]} onclick={() => onfilter(filter === f.key ? null : f.key)}>
      <span class="n {f.key}" class:some={counts[f.key] > 0}>{counts[f.key]}</span> {f.label}
    </button>
  {/each}
</div>

<style>
  .counts { display: flex; gap: var(--sp-2); }
  .count { flex: 1 1 0; min-inline-size: 0; justify-content: center; }
  .count.on { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .n { color: var(--text-dim); }
  .n.some { font-weight: 600; }
  .n.needs.some { color: var(--warning); }
  .n.working.some { color: var(--success); }
  @media (pointer: coarse) {
    .count { min-block-size: 44px; }
  }
</style>
