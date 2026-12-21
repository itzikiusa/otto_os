<script lang="ts">
  // Flow Tasks › Graph & Capacity Insights (OT-06.04, OT-06.05, OT-06.06,
  // OT-06.09, OT-06.10, OT-06.19, OT-06.23, OT-06.32).
  import { untrack } from 'svelte';
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import FlowThreadLink from './FlowThreadLink.svelte';
  import {
    computeCriticalPath,
    explainUnusedCapacity,
    previewDirectionChangeClient,
    type DirectionChangePreview,
    type FlowInsightsReport,
    type TaskWithDeps,
  } from './flowInsights';
  import { getFlowInsights, previewDirectionChange, scopedReplanFlow } from './flowInsightsApi';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { snap }: { snap: FlowRunSnapshot } = $props();

  let remote = $state.raw<FlowInsightsReport | null>(null);
  let loadedFor = '';
  let replanTaskId = $state('');
  let replanReason = $state('');
  let replanBusy = $state(false);
  let directionFiles = $state('');
  let directionSummary = $state('');
  let directionPreview = $state.raw<DirectionChangePreview | null>(null);
  let previewBusy = $state(false);

  $effect(() => {
    const rid = snap.run.id;
    const key = `${rid}:${snap.run.updated_at}:${snap.tasks.length}`;
    if (key === loadedFor) return;
    loadedFor = key;
    const ctrl = new AbortController();
    untrack(() => {
      void getFlowInsights(rid, ctrl.signal)
        .then((data) => {
          if (!ctrl.signal.aborted) remote = data;
        })
        .catch(() => {
          // Local snapshot fallback stays active when daemon insights aren't ready.
        });
    });
    return () => ctrl.abort();
  });

  const criticalPath = $derived(remote?.critical_path ?? computeCriticalPath(snap.tasks as TaskWithDeps[], remote?.checkpoint_revision ?? null));
  const capacity = $derived(remote?.capacity ?? explainUnusedCapacity(snap, null, remote?.disk_estimate ?? null, remote?.retry_stagger?.slots.length ?? 0));
  const disk = $derived(remote?.disk_estimate ?? null);
  const splits = $derived(remote?.task_split_suggestions ?? []);
  const stagger = $derived(remote?.retry_stagger ?? null);
  const attributions = $derived(remote?.line_attribution ?? []);
  const canEdit = $derived(!['completed', 'failed', 'cancelled'].includes(snap.run.status));
  const taskById = $derived(new Map(snap.tasks.map((t) => [t.id, t])));

  function formatGb(bytes: number): string {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }

  async function submitScopedReplan(): Promise<void> {
    if (!replanTaskId || !replanReason.trim()) return;
    replanBusy = true;
    try {
      const res = await scopedReplanFlow(snap.run.id, {
        withdrawn_task_id: replanTaskId,
        reason: replanReason.trim(),
      });
      toasts.success(
        'Scoped replan applied',
        `Replanned ${plural(res.affected_task_ids.length, 'dependent task')}; preserved ${plural(res.preserved_task_ids.length, 'unaffected task')}.`,
      );
      replanTaskId = '';
      replanReason = '';
      await threadFlows.loadRun(snap.run.id);
    } catch (e) {
      toastError('Couldn’t apply the scoped replan', e);
    } finally {
      replanBusy = false;
    }
  }

  async function runDirectionPreview(): Promise<void> {
    const files = directionFiles
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    if (!files.length) return;
    previewBusy = true;
    try {
      directionPreview = await previewDirectionChange(snap.run.id, {
        summary: directionSummary.trim() || 'Direction change preview',
        changed_files: files,
      });
    } catch {
      directionPreview = previewDirectionChangeClient(snap, files, [], remote?.checkpoint_revision ?? null);
    } finally {
      previewBusy = false;
    }
  }
</script>

<section class="fgi" aria-label="Dependency graph and capacity insights" data-testid="flow-graph-insights">
  {#if criticalPath.chain_length > 0}
    <div class="fgi-card" data-testid="flow-critical-path">
      <div class="fgi-head">
        <Icon name="branch" size={13} />
        <strong>Longest dependency chain</strong>
        <Badge tone="info" label="{criticalPath.chain_length} of {criticalPath.total_tasks}" />
        {#if criticalPath.checkpoint_revision}
          <code class="fgi-rev" title="Checkpoint revision">{criticalPath.checkpoint_revision.slice(0, 12)}</code>
        {/if}
      </div>
      <ol class="fgi-chain">
        {#each criticalPath.chain as node (node.task_id)}
          <li class="fgi-node" data-eligible={node.eligible_to_resume}>
            <span class="fgi-seq">#{node.seq}</span>
            <span class="fgi-title" dir="auto">{node.title}</span>
            {#if node.task_id === criticalPath.bottleneck_task_id}
              <Badge tone="warn" label="Bottleneck" />
            {:else if node.eligible_to_resume}
              <Badge tone="ok" label="Eligible" />
            {:else if node.blocked_by.length > 0}
              <Badge tone="neutral" label="Blocked ({node.blocked_by.length})" />
            {/if}
          </li>
        {/each}
      </ol>
      <p class="fgi-dim">
        {plural(criticalPath.eligible_task_ids.length, 'eligible task')} ready to resume · {plural(criticalPath.blocked_task_ids.length, 'blocked task')} waiting on prerequisites.
      </p>
    </div>
  {/if}

  {#if capacity.reasons.length > 0 && (capacity.idle_slots > 0 || capacity.ready_queued_tasks > 0 || capacity.effective_concurrency < capacity.configured_parallel_agents)}
    <div class="fgi-card" data-testid="flow-unused-capacity">
      <div class="fgi-head">
        <Icon name="gauge" size={13} />
        <strong>Unused capacity</strong>
        <Badge tone="warn" label="eff {capacity.effective_concurrency}/{capacity.configured_parallel_agents} · {capacity.idle_slots} idle · {capacity.ready_queued_tasks} queued" />
      </div>
      <ul class="fgi-list">
        {#each capacity.reasons as r (r.code)}
          <li><strong>{r.label}:</strong> {r.detail}</li>
        {/each}
      </ul>
    </div>
  {/if}

  {#if disk}
    <div class="fgi-card" data-testid="flow-disk-estimate">
      <div class="fgi-head">
        <Icon name="box" size={13} />
        <strong>Worktree disk estimate</strong>
        <Badge tone={disk.within_budget ? 'ok' : 'warn'} label={disk.within_budget ? 'Within budget' : `Cap at ${disk.recommended_max_worktrees}`} />
      </div>
      <p class="fgi-dim">
        Peak {formatGb(disk.peak_bytes)} for {plural(disk.planned_worktrees, 'worktree')} ({formatGb(disk.estimated_per_worktree_bytes)} each) · {formatGb(disk.free_disk_bytes)} free.
      </p>
      {#if disk.warning}<p class="fgi-warn">{disk.warning}</p>{/if}
    </div>
  {/if}

  {#if stagger && stagger.slots.length > 0}
    <div class="fgi-card" data-testid="flow-retry-stagger">
      <div class="fgi-head">
        <Icon name="clock" size={13} />
        <strong>Staggered outage retries</strong>
        <Badge tone="info" label="≥ {stagger.min_gap_ms} ms gap" />
      </div>
      <ul class="fgi-list">
        {#each stagger.slots as s (s.worker_key)}
          <li class="fgi-mono">{s.worker_key} · +{s.total_delay_ms} ms (offset {s.stagger_offset_ms} ms)</li>
        {/each}
      </ul>
    </div>
  {/if}

  {#if splits.length > 0}
    <div class="fgi-card" data-testid="flow-split-suggestions">
      <div class="fgi-head">
        <Icon name="split" size={13} />
        <strong>Hotspot split suggestions</strong>
      </div>
      {#each splits as sp (sp.hotspot_file)}
        <div class="fgi-sub">
          <code dir="ltr">{sp.hotspot_file}</code> ({plural(sp.block_count, 'block')})
          <p class="fgi-dim">{sp.rationale}</p>
        </div>
      {/each}
    </div>
  {/if}

  {#if attributions.length > 0}
    <details class="fgi-card" data-testid="flow-line-attribution">
      <summary class="fgi-head">
        <Icon name="file" size={13} />
        <strong>Merged file attribution</strong>
        <Badge tone="neutral" label={plural(attributions.length, 'file')} />
      </summary>
      <ul class="fgi-list">
        {#each attributions as row (`${row.file}:${row.integration_seq}`)}
          <li class="fgi-attr">
            <code dir="ltr">{row.file}</code>
            <span>#{row.task_seq} {row.task_title}</span>
            <FlowThreadLink sessionId={row.worker_session_id} label="Worker" />
          </li>
        {/each}
      </ul>
    </details>
  {/if}

  {#if snap.tasks.length > 0}
    <details class="fgi-card" data-testid="flow-direction-tools">
      <summary class="fgi-head">
        <Icon name="edit" size={13} />
        <strong>Direction change &amp; scoped replan</strong>
      </summary>
      <div class="fgi-tools">
        <div class="fgi-form">
          <label class="fgi-label">
            <span>Preview invalidated completed tasks (comma-separated paths)</span>
            <input class="input" type="text" dir="ltr" bind:value={directionFiles} placeholder="schema.sql, src/api.ts" />
          </label>
          <div class="fgi-row">
            <input class="input fgi-grow" type="text" dir="auto" aria-label="Direction change summary" bind:value={directionSummary} placeholder="Why the direction changed" />
            <button type="button" class="btn small" disabled={previewBusy || !directionFiles.trim()} onclick={() => void runDirectionPreview()}>Preview impact</button>
          </div>
          {#if directionPreview}
            <div class="fgi-preview" data-testid="flow-direction-preview-result">
              <p class="fgi-dim">
                Invalidates {plural(directionPreview.invalidated_completed_tasks.length, 'completed task')} and {plural(directionPreview.invalidated_pending_tasks.length, 'pending task')}; preserves {plural(directionPreview.preserved_completed_tasks.length, 'completed task')}.
              </p>
              {#if directionPreview.invalidated_completed_tasks.length > 0}
                <div class="fgi-preview-group">
                  <strong>Invalidated completed tasks</strong>
                  <ul class="fgi-list">
                    {#each directionPreview.invalidated_completed_tasks as item (item.task_id)}
                      <li>
                        <span class="fgi-seq">#{item.seq}</span>
                        <strong dir="auto">{item.title}</strong>
                        <Badge tone={item.direct ? 'warn' : 'info'} label={item.direct ? 'Direct' : 'Indirect'} />
                        <span class="fgi-dim" dir="auto">— {item.reason}</span>
                      </li>
                    {/each}
                  </ul>
                </div>
              {/if}
              {#if directionPreview.invalidated_pending_tasks.length > 0}
                <div class="fgi-preview-group">
                  <strong>Invalidated pending tasks</strong>
                  <ul class="fgi-list">
                    {#each directionPreview.invalidated_pending_tasks as item (item.task_id)}
                      <li>
                        <span class="fgi-seq">#{item.seq}</span>
                        <strong dir="auto">{item.title}</strong>
                        <Badge tone={item.direct ? 'warn' : 'info'} label={item.direct ? 'Direct' : 'Indirect'} />
                        <span class="fgi-dim" dir="auto">— {item.reason}</span>
                      </li>
                    {/each}
                  </ul>
                </div>
              {/if}
              {#if directionPreview.preserved_completed_tasks.length > 0}
                <div class="fgi-preview-group">
                  <strong>Preserved completed tasks</strong>
                  <ul class="fgi-list">
                    {#each directionPreview.preserved_completed_tasks as tid (tid)}
                      {@const pt = taskById.get(tid)}
                      <li>
                        {#if pt}<span class="fgi-seq">#{pt.seq}</span> <span dir="auto">{pt.title}</span>{:else}<code dir="ltr">{tid}</code>{/if}
                      </li>
                    {/each}
                  </ul>
                </div>
              {/if}
            </div>
          {/if}
        </div>
        {#if canEdit}
          <div class="fgi-form">
            <label class="fgi-label">
              <span>Withdraw dependency &amp; run scoped replan</span>
              <select class="input" bind:value={replanTaskId}>
                <option value="">Select task to withdraw…</option>
                {#each snap.tasks as t (t.id)}<option value={t.id}>#{t.seq} {t.title}</option>{/each}
              </select>
            </label>
            <div class="fgi-row">
              <input class="input fgi-grow" type="text" dir="auto" aria-label="Withdrawal reason" bind:value={replanReason} placeholder="Reason for withdrawing dependency" />
              <button type="button" class="btn small" disabled={replanBusy || !replanTaskId || !replanReason.trim()} onclick={() => void submitScopedReplan()}>Scoped replan</button>
            </div>
          </div>
        {/if}
      </div>
    </details>
  {/if}
</section>

<style>
  .fgi {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-block-end: 10px;
  }
  .fgi-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-xs);
  }
  .fgi-card summary {
    cursor: pointer;
    list-style: none;
  }
  .fgi-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    color: var(--text);
  }
  .fgi-rev {
    margin-inline-start: auto;
    font-family: var(--font-mono);
    color: var(--text-dim);
  }
  .fgi-chain {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .fgi-node {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .fgi-seq {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .fgi-title {
    color: var(--text);
    font-weight: 500;
  }
  .fgi-list {
    margin: 0;
    padding-inline-start: 16px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    color: var(--text);
  }
  .fgi-dim {
    margin: 0;
    color: var(--text-dim);
  }
  .fgi-warn {
    margin: 0;
    color: var(--warning);
  }
  .fgi-mono {
    font-family: var(--font-mono);
  }
  .fgi-sub {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .fgi-attr {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .fgi-tools {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding-block-start: 4px;
  }
  .fgi-form {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .fgi-label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    color: var(--text-dim);
  }
  .fgi-row {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .fgi-grow {
    flex: 1;
    min-inline-size: 0;
  }
</style>
