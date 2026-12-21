<script lang="ts">
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import { INT_FMT } from '../../lib/dateFmt';
  import Badge from '../../lib/components/Badge.svelte';
  import type { PartitionInfo } from '../../lib/api/types';
  let { partitionsList, peekPartition }: { partitionsList: PartitionInfo[]; peekPartition: (id: number) => void } = $props();
  const maxPartCount = $derived(partitionsList.reduce((m, p) => (p.message_count > m ? p.message_count : m), 1));
  const avgPartCount = $derived(
    partitionsList.length > 0
      ? partitionsList.reduce((s, p) => s + p.message_count, 0) / partitionsList.length
      : 0,
  );
  const partsTw = new TableWindow();
  const partsWin = $derived(partsTw.range(partitionsList.length));
  let partsEl = $state<HTMLDivElement>();
  $effect(() => {
    void partsWin;
    partsTw.measure(partsEl);
  });

</script>
      <div
        class="tw-table-wrap"
        class:windowed={partsTw.active(partitionsList.length)}
        bind:this={partsEl}
        bind:clientHeight={partsTw.viewH}
        onscroll={partsTw.onscroll}
      >
        <table class="grid full">
          <thead>
            <tr>
              <th>Partition</th>
              <th>Leader</th>
              <th>Replicas</th>
              <th>ISR</th>
              <th>Low</th>
              <th>High</th>
              <th>Messages</th>
              <th class="skew-col">Skew</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {#if partsWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="9" style="height:{partsWin.top}px"></td></tr>{/if}
            {#each partitionsList.slice(partsWin.start, partsWin.end) as p (p.id)}
              {@const underRep = p.isr.length < p.replicas.length}
              {@const offline = p.isr.length === 0 && p.replicas.length > 0}
              {@const skewed = partitionsList.length > 1 && avgPartCount > 0 && p.message_count > avgPartCount * 2}
              <tr>
                <td class="mono">P{p.id}</td>
                <td>{p.leader}</td>
                <td class="mono">{p.replicas.join(', ')}</td>
                <td class="mono">
                  <span class="isr-cell">
                    {p.isr.join(', ')}
                    {#if offline}
                      <Badge tone="bad" label="Offline" title="No in-sync replicas" />
                    {:else if underRep}
                      <Badge tone="warn" label="Under-rep" title="ISR ({p.isr.length}) < replicas ({p.replicas.length})" />
                    {/if}
                  </span>
                </td>
                <td class="muted mono">{INT_FMT.format(p.low)}</td>
                <td class="muted mono">{INT_FMT.format(p.high)}</td>
                <td class="mono">{INT_FMT.format(p.message_count)}</td>
                <td class="skew-col">
                  <div
                    class="skew-bar-wrap"
                    title="{INT_FMT.format(p.message_count)} msgs ({maxPartCount > 0 ? Math.round((p.message_count / maxPartCount) * 100) : 0}% of max partition)"
                  >
                    <div
                      class="skew-bar"
                      class:skew-warn={skewed}
                      style="width: {maxPartCount > 0 ? Math.max(p.message_count > 0 ? 4 : 0, Math.round((p.message_count / maxPartCount) * 100)) : 0}%"
                    ></div>
                  </div>
                </td>
                <td class="part-act">
                  <button
                    type="button"
                    class="btn small"
                    onclick={() => peekPartition(p.id)}
                    title="Peek latest messages in partition {p.id}"
                  >Peek</button>
                </td>
              </tr>
            {/each}
            {#if partsWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="9" style="height:{partsWin.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
      </div>
<style>
  .mono { font-family: var(--font-mono); }
  .muted { color: var(--text-dim); }
  tr.tw-spacer td { padding: 0; border: 0; }
  table { width: 100%; border-collapse: collapse; font-size: var(--fs-m); }
  th {
    text-align: start;
    font-weight: 500;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 6px 10px;
    position: sticky;
    top: 0;
    background: var(--surface);
  }
  tbody td { padding: 4px 10px; border-top: 1px solid var(--border); }
  .tw-table-wrap {
    flex: 1 1 auto;
    min-height: 0;
    overflow: auto;
  }
  table.grid.full {
    width: 100%;
    display: table;
  }
  .isr-cell {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .skew-col { width: 100px; }
  .skew-bar-wrap {
    width: 88px;
    height: 7px;
    background: color-mix(in srgb, var(--text-dim) 16%, transparent);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .skew-bar {
    height: 100%;
    background: var(--accent);
    border-radius: var(--radius-s);
  }
  .skew-bar.skew-warn { background: var(--warning); }
  .part-act { text-align: end; width: 64px; }
</style>
