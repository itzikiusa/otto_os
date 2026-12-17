<script lang="ts">
  import { VAULT_INT_FMT } from './graphTruncation';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { TruncationNote } from './graphTruncation';
  import { vault } from './vault.svelte';

  interface Props {
    local: boolean;
    nodeCount: number;
    edgeCount: number;
    rawNodeCount: number;
    rawEdgeCount: number;
    hasFocus: boolean;
    truncated: TruncationNote | null;
    loading: boolean;
    simulating: boolean;
    stopped: boolean;
    zoomPct: number;
    controlsOpen: boolean;
    toggleSim: () => void;
    zoomBy: (factor: number) => void;
    resetZoom100: () => void;
    fit: () => void;
    openControls: () => void;
  }
  let { local, nodeCount, edgeCount, rawNodeCount, rawEdgeCount, hasFocus, truncated, loading, simulating, stopped,
    zoomPct, controlsOpen, toggleSim, zoomBy, resetZoom100, fit, openControls }: Props = $props();

  function setScope(aroundNote: boolean): void {
    vault.graphLocal = aroundNote;
    vault.persistView();
  }
</script>

{#if !controlsOpen}
  <button type="button" class="btn small ghost panel-open" onclick={openControls} aria-label="Graph controls" title="Graph controls: filter, focus, forces, display (⌥⌘B)" data-testid="vault-graph-controls">
    <Icon name="filter" size={12} /> Controls
  </button>
{/if}

<div class="graph-overlay">
  <div class="segmented graph-scope" role="group" aria-label="Graph scope">
    <button type="button" aria-pressed={!local} onclick={() => setScope(false)}>Whole vault</button>
    <button type="button" aria-pressed={local} disabled={!vault.notePath}
      title={vault.notePath ?? 'Open a note to view its neighborhood'} onclick={() => setScope(true)}>Around note</button>
  </div>
  <div class="graph-controls">
    <div class="statusbar">
      <span class="counts num">
        {VAULT_INT_FMT.format(nodeCount)}{hasFocus ? ` / ${VAULT_INT_FMT.format(rawNodeCount)}` : ''} nodes ·
        {VAULT_INT_FMT.format(edgeCount)}{hasFocus ? ` / ${VAULT_INT_FMT.format(rawEdgeCount)}` : ''} links
      </span>
      {#if truncated}<Badge tone="warn" label={truncated.label} title={truncated.title} />{/if}
      {#if loading}<Badge label="Loading graph…" />
      {:else if simulating}<Badge tone="accent" label="Simulating…" />{/if}
      {#if nodeCount > 0}<button type="button" class="btn small ghost" onclick={toggleSim}>{stopped ? 'Resume' : 'Stop'} layout</button>{/if}
    </div>
    {#if nodeCount > 0}
      <div class="zoom-hud" role="group" aria-label="Graph zoom controls">
        <button type="button" class="icon-btn zoom-step" aria-label="Zoom out" title="Zoom out (-)" onclick={() => zoomBy(0.8)}><Icon name="minus" size={12} /></button>
        <button type="button" class="btn small ghost num" title="Reset zoom to 100% (0)" onclick={resetZoom100}>{zoomPct}%</button>
        <button type="button" class="icon-btn zoom-step" aria-label="Zoom in" title="Zoom in (+)" onclick={() => zoomBy(1.25)}><Icon name="plus" size={12} /></button>
        <button type="button" class="btn small ghost" aria-label="Fit graph to view" title="Fit graph to view (F)" onclick={fit}>Fit</button>
      </div>
    {/if}
  </div>
</div>

<style>
  .panel-open { position: absolute; inset-block-start: 8px; inset-inline-end: 8px; background: var(--surface); }
  .graph-overlay {
    position: absolute; inset-inline: 10px; inset-block-end: 10px; display: grid; gap: 4px;
    pointer-events: none;
  }
  .graph-scope { justify-self: start; }
  .graph-controls { display: flex; flex-wrap: wrap; gap: 6px; justify-content: space-between; align-items: flex-end; }
  .statusbar, .zoom-hud {
    display: flex; align-items: center; gap: 4px; padding: 4px; max-inline-size: 100%;
    background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-m); box-shadow: var(--shadow-card);
  }
  .graph-scope, .statusbar, .zoom-hud { pointer-events: auto; }
  .statusbar { flex-wrap: wrap; font-size: var(--fs-xs); color: var(--text-dim); padding-inline: 8px; }
  @media (pointer: coarse), (max-width: 640px) {
    .graph-scope > button, .zoom-step { min-block-size: var(--hit-min); min-inline-size: var(--hit-min); }
  }
</style>
