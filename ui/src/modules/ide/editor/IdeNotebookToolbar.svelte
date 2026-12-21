<script lang="ts">
  import type { IdeNotebookKernelInfo, IdeNotebookKernelStatus, IdeMlAcceleratorInfo } from '../../../lib/api/types';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';

  interface Props {
    readOnly: boolean;
    runningCellId: string | null;
    runningAll: boolean;
    canRestart: boolean;
    kernelDebugger: boolean;
    kernels: IdeNotebookKernelInfo[];
    selectedKernelId: string;
    kernelStatus: IdeNotebookKernelStatus | null;
    kernelsLoading: boolean;
    accelerators: IdeMlAcceleratorInfo[];
    hasTarget: boolean;
    varsOpen: boolean;
    preflightOpen: boolean;
    variableCount: number;
    runAllCells: () => Promise<void>;
    interruptKernel: () => Promise<void>;
    restartKernel: () => Promise<void>;
    toggleVariables: () => Promise<void>;
    togglePreflight: () => void;
    chooseKernel: (id: string) => void;
    openMore: (event: MouseEvent) => void;
  }

  let {
    readOnly, runningCellId, runningAll, canRestart, kernelDebugger, kernels,
    selectedKernelId, kernelStatus, kernelsLoading, accelerators, hasTarget,
    varsOpen, preflightOpen, variableCount, runAllCells, interruptKernel, restartKernel,
    toggleVariables, togglePreflight, chooseKernel, openMore,
  }: Props = $props();

  const selected = $derived(kernels.find(k => k.id === selectedKernelId));
  const isJupyter = $derived(selected?.kind === 'jupyter');
  const kernelGroups = $derived.by(() => {
    const jupyter: typeof kernels = [], builtin: typeof kernels = [];
    for (const k of kernels) (k.kind === 'jupyter' ? jupyter : k.kind === 'builtin' ? builtin : null)?.push(k);
    return { jupyter, builtin };
  });
  const jupyterKernels = $derived(kernelGroups.jupyter);
  const builtinKernels = $derived(kernelGroups.builtin);

  const chipState = $derived(kernelStatus && kernelStatus.kernel_id === selectedKernelId ? kernelStatus.state : null);
  const chipTone = $derived(
    chipState === 'dead' ? 'bad' : chipState === 'busy' ? 'warn' : chipState === 'idle' ? 'ok' : 'neutral',
  );

  function formatAccelBadge(a: IdeMlAcceleratorInfo): string {
    const mem = a.memory_mb ? ` · ${Math.round(a.memory_mb / 1024)} GB` : '';
    return `${a.kind.toUpperCase()}: ${a.name}${mem}`;
  }
</script>

<header class="nb-bar">
  <div class="nb-bar-group">
    <button
      type="button"
      class="btn small primary"
      disabled={readOnly || runningCellId !== null || runningAll}
      onclick={() => void runAllCells()}
      data-testid="ide-nb-run-all"
    >
      <Icon name="play" size={12} />
      Run All
    </button>
    <button
      type="button"
      class="btn small ghost"
      disabled={runningCellId === null && !runningAll}
      onclick={() => void interruptKernel()}
      title="Interrupt the running cell"
      aria-label="Interrupt running cell"
    >
      <Icon name="stop" size={12} />
      Interrupt
    </button>
    <button
      type="button"
      class="btn small ghost"
      disabled={!canRestart}
      onclick={() => void restartKernel()}
      title="Restart kernel (outputs stay)"
      aria-label="Restart kernel"
    >
      <Icon name="refresh" size={12} />
      Restart
    </button>
    {#if !isJupyter || kernelDebugger}
      <button
        type="button"
        class="btn small ghost"
        class:is-on={varsOpen}
        onclick={() => void toggleVariables()}
        data-testid="ide-nb-vars-toggle"
      >
        Variables ({variableCount})
      </button>
    {/if}
    <button
      type="button"
      class="btn small ghost"
      class:is-on={preflightOpen}
      onclick={togglePreflight}
      title="Inspect invalidated cells, output size, selective strip, clean replay, and kernel memory"
      data-testid="ide-nb-preflight-toggle"
    >
      <Icon name="archive" size={12} />
      Preflight
    </button>
  </div>

  <div class="nb-bar-group nb-bar-end">
    {#if accelerators.length > 0}
      <Badge tone="accent" variant="outline" label={formatAccelBadge(accelerators[0])} />
    {/if}
    <select
      class="input nb-kernel-sel"
      aria-label="Notebook kernel"
      title={selected?.argv_preview ?? selected?.interpreter ?? 'Notebook kernel'}
      disabled={kernelsLoading || runningCellId !== null}
      value={selectedKernelId}
      onchange={(e) => chooseKernel((e.currentTarget as HTMLSelectElement).value)}
      data-testid="ide-nb-kernel-select"
    >
      {#if kernels.length === 0}
        <option value="">{kernelsLoading ? 'Finding kernels…' : 'No kernel found'}</option>
      {:else}
        {#if jupyterKernels.length > 0}
          <optgroup label="Jupyter kernels">
            {#each jupyterKernels as k (k.id)}
              <option value={k.id}>{k.display_name}</option>
            {/each}
          </optgroup>
        {/if}
        {#if builtinKernels.length > 0}
          <optgroup label="Built-in">
            {#each builtinKernels as k (k.id)}
              <option value={k.id}>{k.display_name}</option>
            {/each}
          </optgroup>
        {/if}
      {/if}
    </select>
    {#if isJupyter && chipState}
      <Badge tone={chipTone} variant="outline" dot label={chipState} testid="ide-nb-kernel-status" title={chipState === 'dead' && kernelStatus?.exit_code != null ? `Exit code ${kernelStatus.exit_code}` : `Kernel ${chipState}`} />
    {/if}
    <button
      type="button"
      class="icon-btn"
      onclick={openMore}
      aria-label="More notebook actions"
      title="More notebook actions"
      data-testid="ide-nb-more"
    >
      <Icon name="more" size={14} />
    </button>
  </div>
</header>

{#if kernels.length === 0 && !kernelsLoading && hasTarget}
  <p class="nb-note">No kernel found. Create a Python environment or install a Jupyter kernel.</p>
{:else if selected?.kind === 'builtin'}
  <p class="nb-note">IPython magics and debugging need ipykernel. Install it from ⋯.</p>
{/if}

<style>
  .nb-bar {
    display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px;
    padding: 6px 10px; border-block-end: 1px solid var(--border); background: var(--surface-2);
  }
  .nb-bar-group { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  .nb-bar-end { margin-inline-start: auto; }
  .nb-kernel-sel { max-inline-size: 280px; min-inline-size: 0; font-size: var(--fs-xs); font-family: var(--font-mono); }
  .nb-note { margin: 0; padding: 4px 12px; font-size: var(--fs-xs); color: var(--text-dim); border-block-end: 1px solid var(--border); }
  .is-on { background: var(--accent-soft); color: var(--accent-text); }
</style>
