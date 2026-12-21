<script lang="ts">
  import type { Snapshot } from './groupHistory';
  let { history }: { history: Snapshot[] } = $props();
  const peak = $derived(Math.max(0, ...history.map(s => s.total)));
  const stamp = (s: Snapshot) => new Date(s.at).toLocaleTimeString();
</script>
<details>
  <summary>Lag history · {history.length} snapshots · {history.filter(s => s.rebalancing).length} during rebalances</summary>
  <div class="plot" dir="ltr">
    {#each history as s}
      <span class:rebalance={s.rebalancing} title={`${stamp(s)} · ${s.state} · lag ${s.total}`}>
        <i style:height={`${100 * s.total / Math.max(1, peak)}%`}></i>
      </span>
    {/each}
  </div>
  <div class="legend"><span>{history[0] ? stamp(history[0]) : ''}</span><span>Peak {peak} · amber bars mark observed rebalances</span><span>{history.length ? stamp(history[history.length - 1]) : ''}</span></div>
  <p>Enable 5s auto to compare offsets produced and committed per second. Estimates use 2–5 recent intervals under one owner. Commits can be batched. Catch-up assumes continued gains. Retention risk assumes the earliest offset keeps advancing at its observed rate.</p>
  <div class="list">
    {#each history as s}
      <div class:rebalance={s.rebalancing}>{stamp(s)} · {s.state} · lag {s.total}</div>
    {/each}
  </div>
</details>
<style>
  details { font-size: var(--fs-xs); color: var(--text-dim); margin-block: 8px; }
  summary { cursor: pointer; color: var(--text); }
  .plot { display: flex; gap: 2px; block-size: 56px; margin-block: 6px; border-block-end: 1px solid var(--border); }
  .plot span { flex: 1; display: flex; align-items: end; justify-content: center; background: var(--surface-2); }
  i { display: block; background: var(--info); inline-size: min(100%, 24px); border-start-end-radius: var(--radius-s); border-start-start-radius: var(--radius-s); }
  .rebalance i { background: var(--warning); }
  .rebalance { background: var(--warning-soft); color: var(--warning); border-block-start: 2px solid var(--warning); }
  .legend { display: flex; justify-content: space-between; flex-wrap: wrap; gap: 4px; }
  .list { max-block-size: 100px; overflow: auto; }
</style>
