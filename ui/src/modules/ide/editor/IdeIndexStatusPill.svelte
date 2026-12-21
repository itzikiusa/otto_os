<script lang="ts">
  // Compact warm symbol-index status & progress indicator for the IDE status strip (OT-16.03).
  // Stays interactive while indexing runs so users can jump to symbols from the warm snapshot.
  import { plural } from '../../../lib/plural';
  import { ide, ideTargetKey } from '../ideStore.svelte';
  import { ideWarmIndex } from '../shell/ideWarmIndexState.svelte';

  const rootKey = $derived(ide.target.root ? ideTargetKey(ide.target) : '');

  $effect(() => {
    ideWarmIndex.useRoot(rootKey);
  });

  const st = $derived(ideWarmIndex.status);
  const visible = $derived(
    Boolean(rootKey) && (st.indexingInProgress || st.indexedFiles > 0 || st.indexedSymbols > 0),
  );

  function compactCount(n: number): string {
    if (n >= 100_000) return `${Math.round(n / 1000)}k`;
    if (n >= 10_000) return `${(n / 1000).toFixed(1).replace(/\.0$/, '')}k`;
    if (n >= 1_000) return `${(n / 1000).toFixed(1)}k`;
    return String(n);
  }

  const label = $derived.by((): string => {
    if (st.indexingInProgress) {
      if (st.warmReady) {
        return `Index · ${compactCount(st.indexedFiles)} (updating ${st.progressPct}%)`;
      }
      return `Indexing · ${st.progressPct}%`;
    }
    const primary = st.indexedSymbols > 0
      ? `${compactCount(st.indexedSymbols)} sym`
      : `${compactCount(st.indexedFiles)} files`;
    return `Index · ${primary}`;
  });

  const tooltip = $derived.by((): string => {
    const counts = `${plural(st.indexedFiles, 'file')}, ${plural(st.indexedSymbols, 'symbol')}`;
    const latency = st.lastQueryMs !== null ? ` · last lookup ${st.lastQueryMs.toFixed(1)} ms` : '';
    if (st.indexingInProgress) {
      return `Warm symbol index active while ${plural(st.pendingUpdates, 'update')} finish (${counts}${latency}) — click to Go to Symbol`;
    }
    return `Warm symbol index ready (${counts}${latency}) — click to Go to Symbol`;
  });
</script>

{#if visible}
  <button
    type="button"
    class="idx-pill"
    class:is-busy={st.indexingInProgress}
    title={tooltip}
    aria-label={tooltip}
    onclick={() => ide.openSearchEverywhere('symbols')}
    data-testid="ide-index-status-pill"
    data-phase={st.phase}
  >
    <span class="idx-dot" class:busy={st.indexingInProgress} class:ok={!st.indexingInProgress && st.warmReady} aria-hidden="true"></span>
    <span class="idx-label">{label}</span>
  </button>
{/if}

<style>
  .idx-pill {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    block-size: 20px;
    padding-inline: var(--sp-3);
    background: transparent;
    border: none;
    border-radius: var(--radius-s);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    white-space: nowrap;
    cursor: pointer;
    min-inline-size: 0;
  }
  .idx-pill:hover {
    background: var(--hover);
    color: var(--text);
  }
  .idx-pill.is-busy {
    color: var(--text);
  }
  .idx-dot {
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    flex-shrink: 0;
    background: var(--text-dim);
  }
  .idx-dot.ok {
    background: var(--success);
  }
  .idx-dot.busy {
    background: var(--warning);
  }
  .idx-label {
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>
