<script lang="ts">
  // Notebook Pre-Save Hygiene, Dependency Invalidation & Kernel Pressure Card
  // (OT-17.20, OT-17.21, OT-17.22, OT-17.23):
  // - Transitive downstream cell invalidation when an input cell changes
  // - Embedded output size preview before saving (per-cell + per-MIME breakdown)
  // - Selective output stripping before committing (cells and/or MIME types)
  // - Active kernel ownership & memory pressure telemetry with eviction hint
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import {
    DEFAULT_OVERSIZED_CELL_BYTES,
    findInvalidatedNotebookCells,
    previewEmbeddedOutputSize,
    stripSelectedNotebookOutputs,
    summarizeKernelOwnershipAndPressure,
    type ActiveKernelOwnershipInput,
    type NotebookOutputStripResult,
  } from '../ideRunDebugNotebooks';

  export interface NotebookReproReport {
    verdict: string;
    safe_to_share: boolean;
    summary: string;
    total_code_cells: number;
    executed_code_cells: number;
    first_failing_cell_index?: number | null;
    first_failing_cell_error?: string | null;
    original_outputs_preserved: boolean;
  }

  interface Props {
    rawIpynb: string;
    changedCellIndex?: number | null;
    oversizedThresholdBytes?: number;
    activeKernels?: readonly ActiveKernelOwnershipInput[];
    memoryBudgetBytes?: number;
    maxKernels?: number;
    reproReport?: NotebookReproReport | null;
    verifyingRepro?: boolean;
    onverifyrepro?: () => void;
    onapplystripped?: (result: NotebookOutputStripResult) => void;
    onshutdownkernel?: (kernelId: string, notebookPath: string) => void;
    onselectcell?: (cellIndex: number) => void;
  }

  let {
    rawIpynb,
    changedCellIndex = null,
    oversizedThresholdBytes = DEFAULT_OVERSIZED_CELL_BYTES,
    activeKernels = [],
    memoryBudgetBytes = 4 * 1024 * 1024 * 1024,
    maxKernels = 12,
    reproReport = null,
    verifyingRepro = false,
    onverifyrepro,
    onapplystripped,
    onshutdownkernel,
    onselectcell,
  }: Props = $props();

  let selectedCells = $state<number[]>([]);
  // OT-17.22: start with no hidden MIME predicate so selecting a cell strips all its outputs
  // (including stream-only cells) unless the user explicitly narrows by MIME type.
  let selectedMimes = $state<string[]>([]);
  let clearExecCounts = $state(false);

  const invalidation = $derived(
    changedCellIndex != null ? findInvalidatedNotebookCells(rawIpynb, changedCellIndex) : null,
  );

  const sizePreview = $derived(
    previewEmbeddedOutputSize(rawIpynb, oversizedThresholdBytes),
  );

  const kernelReport = $derived(
    activeKernels.length > 0
      ? summarizeKernelOwnershipAndPressure(activeKernels, memoryBudgetBytes, maxKernels)
      : null,
  );

  const mimeList = $derived(
    sizePreview ? Object.entries(sizePreview.mimeTotals).sort((a, b) => b[1] - a[1]) : [],
  );

  const availableMimes = $derived(new Set(mimeList.map(([m]) => m)));
  const effectiveSelectedMimes = $derived(selectedMimes.filter((m) => availableMimes.has(m)));

  function fmtBytes(bytes: number): string {
    if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
    if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
    return `${bytes} B`;
  }

  function toggleCell(idx: number): void {
    selectedCells = selectedCells.includes(idx)
      ? selectedCells.filter((c) => c !== idx)
      : [...selectedCells, idx];
  }

  function toggleMime(mime: string): void {
    selectedMimes = selectedMimes.includes(mime)
      ? selectedMimes.filter((m) => m !== mime)
      : [...selectedMimes, mime];
  }

  function applyStrip(): void {
    const res = stripSelectedNotebookOutputs(rawIpynb, {
      cellIndices: selectedCells,
      mimeTypes: effectiveSelectedMimes,
      clearExecutionCounts: clearExecCounts,
    });
    if (res) {
      selectedCells = [];
      onapplystripped?.(res);
    }
  }
</script>

<section class="npc-root" aria-label="Notebook diagnostics and pre-save checks" data-testid="ide-notebook-preflight">
  {#if onverifyrepro || reproReport}
    <div
      class="npc-card"
      class:npc-warn={Boolean(reproReport && !reproReport.safe_to_share)}
      data-testid="ide-notebook-reproducibility"
    >
      <div class="npc-head">
        <Icon name="check" size={14} />
        <span class="npc-title">Clean top-to-bottom replay</span>
        {#if reproReport}
          <Badge
            tone={reproReport.safe_to_share ? 'ok' : 'bad'}
            label={reproReport.safe_to_share ? 'Reproducible' : `Failed at cell #${reproReport.first_failing_cell_index ?? '?'}`}
          />
          {#if reproReport.original_outputs_preserved}
            <Badge tone="neutral" variant="outline" label="Outputs preserved" />
          {/if}
        {/if}
        {#if onverifyrepro}
          <button
            type="button"
            class="btn small"
            style="margin-inline-start: auto"
            disabled={verifyingRepro}
            onclick={onverifyrepro}
            data-testid="ide-notebook-verify-repro-btn"
          >
            <Icon name="play" size={12} />
            <span>{verifyingRepro ? 'Verifying…' : 'Verify clean replay'}</span>
          </button>
        {/if}
      </div>
      {#if reproReport}
        <p class="npc-copy">{reproReport.summary}</p>
        {#if reproReport.first_failing_cell_index != null}
          {@const failIdx = reproReport.first_failing_cell_index}
          <div class="npc-row">
            <button
              type="button"
              class="btn small ghost"
              onclick={() => onselectcell?.(failIdx)}
            >
              Jump to cell #{failIdx}
            </button>
            <span class="npc-dim">{reproReport.first_failing_cell_error ?? reproReport.summary}</span>
          </div>
        {/if}
      {:else}
        <p class="npc-dim">Run an isolated top-to-bottom replay before sharing without altering interactive kernel state or outputs.</p>
      {/if}
    </div>
  {/if}

  {#if invalidation && invalidation.invalidatedCells.length > 0}
    <div class="npc-card npc-info" data-testid="ide-notebook-invalidated-cells">
      <div class="npc-head">
        <Icon name="pipeline" size={14} />
        <span class="npc-title">Cells invalidated by cell #{invalidation.changedCellIndex}</span>
        <Badge tone="warn" label={plural(invalidation.invalidatedCells.length, 'stale cell')} />
      </div>
      <div class="npc-list">
        {#each invalidation.invalidatedCells as entry (entry.cellIndex)}
          <div class="npc-row">
            <button
              type="button"
              class="btn small ghost"
              onclick={() => onselectcell?.(entry.cellIndex)}
            >
              Cell #{entry.cellIndex}
            </button>
            <span class="npc-dim">depends on {entry.viaSymbols.join(', ') || `cell #${entry.invalidatedByCell}`}</span>
            <Badge tone="neutral" variant="outline" label={`depth ${entry.depth}`} />
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if sizePreview}
    <div class="npc-card" class:npc-warn={sizePreview.bloatRisk === 'high'} data-testid="ide-notebook-output-size">
      <div class="npc-head">
        <Icon name="archive" size={14} />
        <span class="npc-title">Pre-save embedded output size</span>
        <Badge
          tone={sizePreview.bloatRisk === 'high' ? 'bad' : sizePreview.bloatRisk === 'moderate' ? 'warn' : 'ok'}
          label={`${fmtBytes(sizePreview.totalOutputBytes)} (${sizePreview.outputSharePct}%)`}
        />
      </div>
      <p class="npc-copy">{sizePreview.summary}</p>

      {#if mimeList.length > 0}
        <div class="npc-mimes" data-testid="ide-notebook-strip-controls">
          {#each mimeList as [mime, bytes] (mime)}
            <label class="npc-check">
              <input
                type="checkbox"
                checked={selectedMimes.includes(mime)}
                aria-label={`Select MIME type ${mime} to strip`}
                onchange={() => toggleMime(mime)}
              />
              <span class="mono npc-mime" dir="ltr">{mime}</span>
              <span class="npc-dim">{fmtBytes(bytes)}</span>
            </label>
          {/each}
        </div>
      {/if}

      {#if sizePreview.cells.length > 0}
        <div class="npc-list">
          {#each sizePreview.cells as c (c.cellIndex)}
            <div class="npc-row">
              <label class="npc-check">
                <input
                  type="checkbox"
                  checked={selectedCells.includes(c.cellIndex)}
                  aria-label={`Select cell ${c.cellIndex} outputs to strip`}
                  onchange={() => toggleCell(c.cellIndex)}
                />
                <span class="mono" dir="ltr">Cell #{c.cellIndex}</span>
              </label>
              <span class="npc-dim">{fmtBytes(c.outputBytes)}</span>
              {#if c.exceedsThreshold}
                <Badge tone="bad" variant="outline" label="Oversized" />
              {/if}
            </div>
          {/each}
        </div>
        <div class="npc-actions">
          <label class="npc-check">
            <input type="checkbox" bind:checked={clearExecCounts} />
            <span class="npc-dim">Clear execution counts</span>
          </label>
          <button
            type="button"
            class="btn small"
            onclick={applyStrip}
            disabled={selectedCells.length === 0 && effectiveSelectedMimes.length === 0}
            data-testid="ide-notebook-strip-apply"
          >
            <Icon name="trash" size={12} /><span>Strip selected outputs before commit</span>
          </button>
        </div>
      {/if}
    </div>
  {/if}

  {#if kernelReport}
    <div
      class="npc-card"
      class:npc-warn={kernelReport.pressureLevel === 'high' || kernelReport.pressureLevel === 'critical'}
      data-testid="ide-notebook-kernel-pressure"
    >
      <div class="npc-head">
        <Icon name="gauge" size={14} />
        <span class="npc-title">Active kernels & memory pressure</span>
        <Badge
          tone={kernelReport.pressureLevel === 'critical' ? 'bad' : kernelReport.pressureLevel === 'high' || kernelReport.pressureLevel === 'elevated' ? 'warn' : 'ok'}
          label={`${kernelReport.utilizationPct}% · ${kernelReport.pressureLevel}`}
        />
        <Badge
          tone="neutral"
          variant="outline"
          label={`${kernelReport.totalKernels}/${kernelReport.maxKernels} slots`}
        />
      </div>
      {#if kernelReport.recommendedAction}
        <p class="npc-copy">{kernelReport.recommendedAction}</p>
      {/if}
      <div class="npc-list">
        {#each kernelReport.kernels as k (k.rowKey)}
          <div class="npc-row">
            <span class="mono npc-mime" dir="ltr">{k.notebookPath}</span>
            <span class="npc-dim">{k.owner} · {k.configName} · {fmtBytes(k.rssBytes)} ({k.shareOfBudgetPct}%)</span>
            {#if k.evictionCandidate}
              <Badge tone="warn" label="Eviction candidate" />
            {/if}
            {#if onshutdownkernel}
              <button
                type="button"
                class="icon-btn"
                aria-label={`Shut down kernel for ${k.notebookPath}`}
                title={`Shut down kernel for ${k.notebookPath}`}
                onclick={() => onshutdownkernel(k.kernelId, k.notebookPath)}
              >
                <Icon name="x" size={12} />
              </button>
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {/if}
</section>

<style>
  .npc-root { display: flex; flex-direction: column; gap: 10px; }
  .npc-card { display: flex; flex-direction: column; gap: 8px; padding: 10px 12px; border-radius: var(--radius-m); border: 1px solid var(--border); background: var(--surface-2); }
  .npc-info { border-color: var(--accent-line); background: var(--accent-faint); }
  .npc-warn { border-color: var(--warning); background: var(--warning-soft); }
  .npc-head { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; color: var(--text); }
  .npc-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .npc-copy { margin: 0; font-size: var(--fs-xs); color: var(--text); }
  .npc-dim { font-size: var(--fs-xs); color: var(--text-dim); }
  .npc-mimes { display: flex; flex-wrap: wrap; gap: 10px; }
  .npc-check { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--text); }
  .npc-mime { font-size: var(--fs-xs); color: var(--accent-text); }
  .npc-list { display: flex; flex-direction: column; gap: 4px; }
  .npc-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 4px 6px; border-radius: var(--radius-s); background: var(--surface); }
  .npc-actions { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
</style>
