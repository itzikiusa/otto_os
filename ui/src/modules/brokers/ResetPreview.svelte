<script lang="ts">
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import { INT_FMT } from '../../lib/dateFmt';
  import { plural } from '../../lib/plural';
  import Icon from '../../lib/components/Icon.svelte';
  import type { DryRunResp } from './types';
  let { dryRunResult, blocked, close }: { dryRunResult: DryRunResp; blocked: boolean; close: () => void } = $props();
  const dryRunTw = new TableWindow();
  const dryRunWin = $derived(dryRunTw.range(dryRunResult?.partitions.length ?? 0));
  let dryRunEl = $state<HTMLDivElement>();
  $effect(() => {
    void dryRunWin;
    dryRunTw.measure(dryRunEl);
  });
  $effect(() => {
    void dryRunResult;
    dryRunTw.reset(dryRunEl);
  });

</script>
        <div class="dryrun-preview">
          <div class="dryrun-summary">
            <span>Preview: lag <strong>{INT_FMT.format(dryRunResult.total_lag_before)}</strong>
            → <strong class:ok={dryRunResult.total_lag_after < dryRunResult.total_lag_before}
                       class:warn={dryRunResult.total_lag_after > dryRunResult.total_lag_before}>
              {INT_FMT.format(dryRunResult.total_lag_after)}</strong>
            ({plural(dryRunResult.partitions.length, 'partition')} affected)
            </span>
            <button
              type="button"
              class="icon-btn close-dry"
              onclick={close}
              aria-label="Close preview"
              title="Close preview"
            >
              <Icon name="x" size={12} />
            </button>
          </div>
          <div
            class="dryrun-wrap"
            class:windowed={dryRunTw.active(dryRunResult.partitions.length)}
            bind:this={dryRunEl}
            bind:clientHeight={dryRunTw.viewH}
            onscroll={dryRunTw.onscroll}
          >
          <table class="dryrun-table">
            <thead><tr><th>Topic</th><th>P</th><th>Current</th><th>Target</th><th>Lag Δ</th></tr></thead>
            <tbody>
              {#if dryRunWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="5" style="height:{dryRunWin.top}px"></td></tr>{/if}
              {#each dryRunResult.partitions.slice(dryRunWin.start, dryRunWin.end) as p (p.topic + '-' + p.partition)}
                <tr>
                  <td class="mono">{p.topic}</td>
                  <td>{p.partition}</td>
                  <td class="muted">{INT_FMT.format(p.current_offset)}</td>
                  <td class="muted">{INT_FMT.format(p.target_offset)}</td>
                  <td class:ok={p.lag_delta > 0} class:warn={p.lag_delta < 0}>
                    {p.lag_delta >= 0 ? '-' : '+'}{INT_FMT.format(Math.abs(p.lag_delta))}
                  </td>
                </tr>
              {/each}
              {#if dryRunWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="5" style="height:{dryRunWin.bottom}px"></td></tr>{/if}
            </tbody>
          </table>
          </div>
          {#if !blocked}<p class="muted small">Click <strong>Reset</strong> above to apply after reviewing.</p>{/if}
        </div>
<style>
  .dryrun-wrap { max-block-size: 60vh; overflow: auto; }
  .dryrun-wrap th { position: sticky; inset-block-start: 0; background: var(--surface); }
  .dryrun-table .tw-spacer td { border: 0; padding: 0; }
  .mono { font-family: var(--font-mono); }
  .muted { color: var(--text-dim); }
  .small { font-size: var(--fs-xs); }
  /* Dry-run preview */
  .dryrun-preview {
    margin-top: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .dryrun-summary {
    display: flex;
    align-items: center;
    padding: 6px 10px;
    background: var(--accent-faint);
    font-size: var(--fs-s);
    gap: 8px;
  }
  .dryrun-summary .ok { color: var(--success); }
  .dryrun-summary .warn { color: var(--warning); }
  .close-dry { margin-inline-start: auto; flex: none; }
  .dryrun-table { width: 100%; border-collapse: collapse; font-size: var(--fs-s); }
  .dryrun-table th { text-align: start; padding: 4px 8px; color: var(--text-dim); font-size: var(--fs-xs); font-weight: 500; border-bottom: 1px solid var(--border); }
  .dryrun-table td { padding: 2px 8px; border-top: 1px solid var(--border); }
  .dryrun-table td.ok { color: var(--success); }
  .dryrun-table td.warn { color: var(--warning); }
  .dryrun-preview p { padding: 4px 10px; margin: 0; }

</style>
