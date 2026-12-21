<script lang="ts">
  // Verified process-tree stop confirmation modal (OT-05.03).
  // Shows attached processes (selected by default), detached owned processes
  // (selectable per-process with ports/effects), and unrelated processes
  // (locked non-selectable — NEVER stopped).
  import Modal from '../../lib/components/Modal.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import {
    classifyProcessTree,
    evidenceLabel,
    planSessionStop,
    toggleProcessSelection,
    type ClassifiedProcess,
    type ProcessSnapshot,
    type SessionStopPlan,
    type SessionTreeTarget,
  } from './processTreeStop';

  let {
    sessionTitle,
    target,
    snapshots,
    loading = false,
    loadError = null,
    busy = false,
    onconfirm,
    onclose,
  }: {
    sessionTitle: string;
    target: SessionTreeTarget;
    snapshots: ProcessSnapshot[];
    loading?: boolean;
    loadError?: string | null;
    busy?: boolean;
    onconfirm: (plan: SessionStopPlan) => void | Promise<void>;
    onclose: () => void;
  } = $props();

  const classified = $derived(classifyProcessTree(target, snapshots));
  let selectedPids = $state<number[]>([]);
  let lastSnapshotKey = '';

  $effect(() => {
    const key = snapshots.map((s) => s.pid).join(',');
    if (key !== lastSnapshotKey) {
      lastSnapshotKey = key;
      selectedPids = classified.filter((p) => p.default_selected).map((p) => p.snapshot.pid);
    }
  });

  const plan = $derived(planSessionStop(target, snapshots, selectedPids));
  const attached = $derived(classified.filter((p) => p.ownership === 'owned_attached'));
  const detached = $derived(classified.filter((p) => p.ownership === 'owned_detached'));
  const unrelated = $derived(classified.filter((p) => p.ownership === 'unrelated'));

  function isSelected(pid: number): boolean {
    return plan.selected_pids.includes(pid);
  }

  function onToggle(pid: number): void {
    selectedPids = toggleProcessSelection(classified, plan.selected_pids, pid);
  }

  function formatPortList(ports: number[]): string {
    return ports.map((p) => `:${p}`).join(', ');
  }

  function submit(): void {
    if (busy || plan.selected_pids.length === 0) return;
    void onconfirm(plan);
  }
</script>

<Modal
  title={`Stop processes for ${sessionTitle}`}
  width={560}
  dismissable={!busy}
  {onclose}
>
  <div class="stop-tree" data-testid="session-stop-tree-modal">
    <p class="stop-lead">
      Review verified process ownership before stopping. Only selected processes owned by this session will receive a stop signal.
    </p>

    {#if loading}
      <p class="stop-lead" data-testid="stop-tree-loading">Inspecting live session processes…</p>
    {:else if loadError}
      <p class="stop-lead" data-testid="stop-tree-error">{loadError}</p>
    {:else if classified.length === 0}
      <p class="stop-lead" data-testid="stop-tree-empty">No live owned processes were found for this session.</p>
    {/if}

    <div class="stop-summary" data-testid="stop-tree-summary">
      <Badge tone="bad" label={`${plural(plan.selected_pids.length, 'process', 'processes')} will stop`} />
      {#if plan.skipped_owned_detached_pids.length > 0}
        <Badge tone="warn" variant="outline" label={`${plural(plan.skipped_owned_detached_pids.length, 'detached process', 'detached processes')} kept running`} />
      {/if}
      {#if plan.protected_unrelated_pids.length > 0}
        <Badge tone="neutral" variant="outline" label={`${plural(plan.protected_unrelated_pids.length, 'unrelated process', 'unrelated processes')} protected`} />
      {/if}
    </div>

    {#if plan.affected_ports.length > 0 || plan.preserved_ports.length > 0}
      <div class="stop-ports" data-testid="stop-tree-ports">
        {#if plan.affected_ports.length > 0}
          <span class="port-line stop">Ports closing: <code dir="ltr">{formatPortList(plan.affected_ports)}</code></span>
        {/if}
        {#if plan.preserved_ports.length > 0}
          <span class="port-line keep">Ports staying open: <code dir="ltr">{formatPortList(plan.preserved_ports)}</code></span>
        {/if}
      </div>
    {/if}

    {#snippet processRow(entry: ClassifiedProcess)}
      {@const pid = entry.snapshot.pid}
      {@const checked = isSelected(pid)}
      <label
        class="proc-row {entry.ownership}"
        class:locked={!entry.selectable}
        data-pid={pid}
        data-ownership={entry.ownership}
      >
        {#if entry.selectable}
          <input
            type="checkbox"
            {checked}
            disabled={busy}
            onchange={() => onToggle(pid)}
          />
        {:else}
          <span class="proc-lock" title="Unrelated process — locked and will never be stopped">
            <Icon name="lock" size={12} />
          </span>
        {/if}
        <span class="proc-main">
          <span class="proc-top">
            <code class="proc-cmd" dir="ltr">{entry.snapshot.command}</code>
            <span class="proc-pid" dir="ltr">PID {pid}</span>
          </span>
          <span class="proc-meta">
            <span>{entry.effect_summary}</span>
            <span class="proc-evidence">· {evidenceLabel(entry.evidence)}</span>
          </span>
        </span>
      </label>
    {/snippet}

    {#if attached.length > 0}
      <section class="proc-group" aria-label="Attached session processes">
        <header class="group-head">
          <span class="group-title">Attached session processes</span>
          <Badge tone="bad" label="Selected by default" />
        </header>
        <div class="group-list">
          {#each attached as entry (entry.snapshot.pid)}
            {@render processRow(entry)}
          {/each}
        </div>
      </section>
    {/if}

    {#if detached.length > 0}
      <section class="proc-group" aria-label="Detached processes owned by this session">
        <header class="group-head">
          <span class="group-title">Detached processes owned by this session</span>
          <Badge tone="warn" label="Optional · select to stop" />
        </header>
        <div class="group-list">
          {#each detached as entry (entry.snapshot.pid)}
            {@render processRow(entry)}
          {/each}
        </div>
      </section>
    {/if}

    {#if unrelated.length > 0}
      <section class="proc-group" aria-label="Unrelated processes">
        <header class="group-head">
          <span class="group-title">Unrelated processes in workspace</span>
          <Badge tone="neutral" label="Unrelated — will NOT be stopped" />
        </header>
        <div class="group-list">
          {#each unrelated as entry (entry.snapshot.pid)}
            {@render processRow(entry)}
          {/each}
        </div>
      </section>
    {/if}
  </div>

  {#snippet footer()}
    <div class="stop-footer">
      <button type="button" class="btn ghost" disabled={busy} onclick={onclose}>Cancel</button>
      <button
        type="button"
        class="btn danger"
        disabled={busy || plan.selected_pids.length === 0}
        onclick={submit}
        data-testid="stop-tree-confirm"
      >{busy ? 'Stopping…' : `Stop ${plural(plan.selected_pids.length, 'selected process', 'selected processes')}`}</button>
    </div>
  {/snippet}
</Modal>

<style>
  .stop-tree {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
    font-size: var(--fs-s);
  }
  .stop-lead {
    margin: 0;
    color: var(--text-dim);
    line-height: 1.45;
  }
  .stop-summary {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-3);
  }
  .stop-ports {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-4);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    border: 1px solid var(--border);
    font-size: var(--fs-xs);
  }
  .port-line.stop {
    color: var(--danger);
  }
  .port-line.keep {
    color: var(--text-dim);
  }
  .stop-ports code {
    font-family: var(--font-mono);
  }
  .proc-group {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .group-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
  }
  .group-title {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text);
  }
  .group-list {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .proc-row {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-4);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-inline-start: 2px solid var(--border-strong);
    cursor: pointer;
    text-align: start;
  }
  .proc-row.owned_attached {
    border-inline-start-color: var(--danger);
  }
  .proc-row.owned_detached {
    border-inline-start-color: var(--warning);
  }
  .proc-row.unrelated {
    border-inline-start-color: var(--border-strong);
    background: var(--surface);
    cursor: default;
  }
  .proc-row input[type='checkbox'] {
    margin-block-start: var(--sp-1);
    flex-shrink: 0;
  }
  .proc-lock {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    margin-block-start: var(--sp-1);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .proc-main {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    min-inline-size: 0;
    flex: 1 1 auto;
  }
  .proc-top {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: var(--sp-3);
  }
  .proc-cmd {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .proc-pid {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .proc-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .proc-evidence {
    color: var(--text-dim);
  }
  .stop-footer {
    display: flex;
    justify-content: flex-end;
    gap: var(--sp-3);
    inline-size: 100%;
  }
</style>
