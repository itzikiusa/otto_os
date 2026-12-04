<script lang="ts">
  // The live Flow bar inside a thread that runs (or ran) a Thread Flow (lazy):
  // phase stepper, task counts, open-question alert, tokens / savings / heavy-
  // lock wait / disk·CPU·RAM health, Pause · Resume · Skip step · Cancel, and
  // Open Flow Monitor. Renders nothing for a thread with no flow.
  import { untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toastError } from '../../../lib/toastError';
  import type { FlowControlAction } from '../../../lib/api/types';
  import { plural } from '../../../lib/plural';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { threads } from '../threadsStore.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import { compactNumber, durationLabel, flowCounts, runIsLive, runMeta, stepMeta } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { sessionId, workspaceId }: { sessionId: string; workspaceId: string } = $props();

  $effect(() => {
    const wid = workspaceId;
    const sid = sessionId;
    untrack(() => void threadFlows.ensureForSession(wid, sid));
  });

  const snap = $derived(threadFlows.snapshotFor(sessionId));
  const run = $derived(snap?.run ?? null);
  const counts = $derived(snap ? flowCounts(snap) : null);
  const current = $derived(
    snap?.steps.find((s) => s.id === run?.current_step_id)
      ?? snap?.steps.find((s) => s.status === 'running' || s.status === 'waiting_input' || s.status === 'failed')
      ?? null,
  );
  const currentSpec = $derived(current && run ? (run.config.steps[current.step_order] ?? null) : null);
  const canSkipCurrent = $derived(!!current && current.status !== 'completed' && (currentSpec?.skippable ?? true));
  const live = $derived(run ? runIsLive(run.status) : false);
  const m = $derived(run?.metrics ?? {});
  const res = $derived(m.resources ?? null);
  const tokens = $derived((m.tokens_in ?? 0) + (m.tokens_out ?? 0));
  // On phones (portrait or landscape), start collapsed so the Flow header
  // stays one crisp row and never pushes the thread's composer off-screen.
  let collapsed = $state(untrack(() => viewport.isPhone || viewport.isShort));
  let busy = $state(false);

  function openMonitor(tab: typeof threadFlows.monitorTab = 'tasks'): void {
    threadFlows.monitorTab = tab;
    threads.setInspectorTab('flow');
  }

  async function control(action: FlowControlAction, adoptReply = false): Promise<void> {
    if (!run || busy) return;
    // Snapshot the run identity before any async confirmation dialog so a run
    // switch on this thread cannot redirect Cancel/Resume to a different run.
    const runId = run.id;
    const runTitle = run.title;
    const runStatus = run.status;
    const stepKey = action === 'skip_step' ? current?.step_key : undefined;
    if (action === 'cancel') {
      const failed = runStatus === 'failed';
      const body = failed
        ? 'Deletes this flow’s worktrees, including any uncommitted agent changes.'
        : 'Running agents stop and this flow’s worktrees are removed; already-integrated changes in your checkout stay.';
      const ok = await confirmer.ask(body, {
        title: failed ? `Discard “${runTitle}”?` : `Cancel “${runTitle}”?`,
        confirmLabel: failed ? 'Discard flow' : 'Cancel flow',
        danger: true,
      });
      if (!ok) return;
    }
    busy = true;
    try {
      await threadFlows.control(runId, action, stepKey, adoptReply);
    } catch (e) {
      toastError('Couldn’t change the flow', e);
    } finally {
      busy = false;
    }
  }
</script>

{#if run && snap && counts}
  <section class="tfb" class:collapsed aria-label="Flow: {run.preset_name}" data-testid="thread-flow-banner">
    <div class="tfb-row">
      <button type="button" class="icon-btn" aria-expanded={!collapsed} aria-label={collapsed ? 'Expand flow' : 'Collapse flow'} title={collapsed ? 'Expand flow' : 'Collapse flow'} onclick={() => (collapsed = !collapsed)}>
        <Icon name={collapsed ? 'chevronRight' : 'chevronDown'} size={12} />
      </button>
      <Icon name="split" size={13} />
      <strong class="tfb-name ellipsis" title={run.title}>{run.preset_name}</strong>
      <FlowBadge meta={runMeta(run.status)} testid="thread-flow-status" />
      <span class="tfb-counts ellipsis" data-testid="thread-flow-counts">
        {counts.done}/{counts.tasks} tasks done · {counts.reviewing} reviewing · {plural(counts.openQuestions, 'open question')}
      </span>
      {#if counts.openQuestions > 0}
        <button type="button" class="tfb-alert" data-testid="thread-flow-questions-alert" onclick={() => openMonitor('questions')}>
          <Icon name="help" size={12} />{counts.openQuestions} waiting for you
        </button>
      {/if}
      <span class="tfb-grow"></span>
      {#if live}
        {#if run.status === 'paused'}
          <button type="button" class="icon-btn" disabled={busy} aria-label="Resume flow" title="Resume flow" data-testid="thread-flow-resume" onclick={() => void control('resume')}><Icon name="play" size={13} /></button>
        {:else}
          <button type="button" class="icon-btn" disabled={busy} aria-label="Pause flow" title="Pause flow" data-testid="thread-flow-pause" onclick={() => void control('pause')}><Icon name="pause" size={13} /></button>
        {/if}
        {#if canSkipCurrent && current}
          <button type="button" class="icon-btn" disabled={busy} aria-label="Skip step {current.title}" title="Skip step: {current.title}" onclick={() => void control('skip_step')}><Icon name="stepOver" size={13} /></button>
        {/if}
        <button type="button" class="icon-btn" disabled={busy} aria-label="Cancel flow" title="Cancel flow" onclick={() => void control('cancel')}><Icon name="stop" size={13} /></button>
      {:else if run.status === 'failed'}
        <button type="button" class="btn small primary" disabled={busy} data-testid="thread-flow-retry" title="Retry the failed step with a fresh budget" onclick={() => void control('resume')}>
          <Icon name="play" size={12} /> Continue flow
        </button>
        <button type="button" class="btn small ghost" disabled={busy} data-testid="thread-flow-adopt-reply" title="Import a completed JSON report from this thread into the failed step" onclick={() => void control('resume', true)}>
          Use reply
        </button>
        {#if canSkipCurrent && current}
          <button type="button" class="icon-btn" disabled={busy} aria-label="Skip step {current.title}" title="Skip failed step: {current.title}" onclick={() => void control('skip_step')}><Icon name="stepOver" size={13} /></button>
        {/if}
        <button type="button" class="icon-btn" disabled={busy} aria-label="Discard failed flow" title="Discard failed flow and clean up worktrees" data-testid="thread-flow-discard" onclick={() => void control('cancel')}><Icon name="stop" size={13} /></button>
      {/if}
      <button type="button" class="btn small ghost" data-testid="thread-flow-open-monitor" onclick={() => openMonitor()}>
        <span class="tfb-mon-full">Open Flow Monitor</span><span class="tfb-mon-short">Monitor</span>
      </button>
    </div>
    {#if run.error_message}
      <p class="tfb-err-bar" data-testid="thread-flow-error" title={run.error_message}>{run.error_message}</p>
    {/if}
    {#if !collapsed}
      <ol class="tfb-steps" aria-label="Phases">
        {#each snap.steps as s (s.id)}
          {@const sm = stepMeta(s.status)}
          <li class="tfb-step tfb-{sm.tone}" class:now={s.id === current?.id} title="{s.title} — {sm.label}">
            <span class="tfb-dot" aria-hidden="true"></span><span class="ellipsis">{s.title}</span>
          </li>
        {/each}
      </ol>
      <div class="tfb-health" data-testid="thread-flow-health">
        <span title="Tokens in + out (cached: {compactNumber(m.tokens_cached)})"><Icon name="sigma" size={12} />{compactNumber(tokens)} tokens</span>
        {#if m.tokens_saved_estimate}<span class="ok" title="Saved by the shared digest, delta re-reviews and dedup">−{compactNumber(m.tokens_saved_estimate)} saved</span>{/if}
        {#if m.heavy_lock_holder || (m.lock_wait_secs ?? 0) > 0}
          <span title="Heavy build/test lock: {m.heavy_lock_holder ?? 'free'}{m.heavy_lock_queue_depth ? `, ${m.heavy_lock_queue_depth} waiting` : ''}"><Icon name="lock" size={12} />{durationLabel(m.lock_wait_secs)} lock wait</span>
        {/if}
        {#if res}
          <span class:warn={!!res.warning} title={res.warning ?? 'Machine health'}>
            <Icon name="gauge" size={12} />Disk {res.free_disk_gb != null ? `${Math.round(res.free_disk_gb)} GB` : '—'} · CPU {res.cpu_load_pct != null ? `${Math.round(res.cpu_load_pct)}%` : '—'} · RAM {res.ram_used_pct != null ? `${Math.round(res.ram_used_pct)}%` : '—'}
          </span>
        {/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  .tfb {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 6px 10px 0;
    padding: 6px 10px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .tfb.collapsed {
    padding-block-end: 6px;
  }
  .tfb-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 6px;
    min-inline-size: 0;
  }
  .tfb-row > :global(svg) {
    flex: none;
    color: var(--accent-text);
  }
  .tfb-name {
    flex: 0 1 auto;
    min-inline-size: 0;
    max-inline-size: 180px;
    color: var(--text);
  }
  .tfb-counts {
    flex: 1 1 0;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tfb-grow {
    flex: 1 0 0;
  }
  .tfb-alert {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex: none;
    block-size: 20px;
    padding-inline: 8px;
    border: 1px solid var(--warning);
    border-radius: 999px;
    background: var(--warning-soft);
    color: var(--warning);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .tfb-steps {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    gap: 4px;
    overflow-x: auto;
  }
  .tfb-step {
    flex: 1 1 0;
    min-inline-size: 64px;
    display: flex;
    align-items: center;
    gap: 4px;
    padding-block-start: 4px;
    border-block-start: 3px solid var(--border);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tfb-step.now {
    color: var(--text);
    font-weight: 500;
  }
  .tfb-dot {
    flex: none;
    inline-size: 6px;
    block-size: 6px;
    border-radius: 50%;
    background: var(--border-strong);
  }
  .tfb-info {
    border-color: var(--info);
  }
  .tfb-info .tfb-dot {
    background: var(--info);
  }
  .tfb-success {
    border-color: var(--success);
  }
  .tfb-success .tfb-dot {
    background: var(--success);
  }
  .tfb-warning {
    border-color: var(--warning);
  }
  .tfb-warning .tfb-dot {
    background: var(--warning);
  }
  .tfb-danger {
    border-color: var(--danger);
  }
  .tfb-danger .tfb-dot {
    background: var(--danger);
  }
  .tfb-muted {
    text-decoration: line-through;
  }
  .tfb-health {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tfb-mon-short {
    display: none;
  }
  .tfb-err-bar {
    margin: 0;
    font-size: var(--fs-xs);
    line-height: 1.35;
    color: var(--danger);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    overflow-wrap: anywhere;
  }
  @media (max-width: 640px) {
    .tfb {
      margin: 4px 8px 0;
      padding: 6px 8px;
      gap: 4px;
    }
    .tfb-counts,
    .tfb-mon-full {
      display: none;
    }
    .tfb-mon-short {
      display: inline;
    }
    .tfb-name {
      max-inline-size: 130px;
    }
  }
  .tfb-health span {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .tfb-health .ok {
    color: var(--success);
  }
  .tfb-health .warn {
    color: var(--warning);
  }
</style>
