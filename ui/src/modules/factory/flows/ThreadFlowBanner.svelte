<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { flowRunState } from './flowRunState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import GoalSummary from '../../../lib/components/GoalSummary.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { plural } from '../../../lib/plural';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { scrollBehavior } from '../../../lib/motion';
  import { threads } from '../../threads/threadsStore.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import { controlFlow, flowControlsPending, hasFlowReply } from './flowControls.svelte';
  import { checkCounts, flowCounts, runIsLive, runMeta, stagesShown, stepMeta, type MonitorTab } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';

  let { sessionId, workspaceId }: { sessionId: string; workspaceId: string } = $props();

  $effect(() => {
    const wid = workspaceId;
    const sid = sessionId;
    untrack(() => void threadFlows.ensureForSession(wid, sid));
  });

  const found = $derived(threadFlows.snapshotFor(sessionId));
  // A worker resolves its run for the Monitor. Only the root shows this bar.
  const snap = $derived(found?.run.root_session_id === sessionId ? found : null);
  const run = $derived(snap?.run ?? null);
  const counts = $derived(snap ? flowCounts(snap) : null);
  const executing = $derived(run && ['queued', 'running', 'waiting_input'].includes(run.status));
  const workers = $derived(executing ? snap?.agents.filter((a) => a.status === 'running' && !a.finished_at).length ?? 0 : 0);
  const locks = $derived(executing ? snap?.agents.filter((a) => a.status === 'waiting_lock' && !a.finished_at).length ?? 0 : 0);
  const checks = $derived(snap ? checkCounts(snap.checks ?? []) : null);
  const stages = $derived(snap ? stagesShown(snap.steps) : null);
  /** Checks that need a decision and open questions: one alert, landing on the checklist first. */
  const waiting = $derived((checks?.needsYou ?? 0) + (counts?.openQuestions ?? 0));
  const current = $derived(
    snap?.steps.find((s) => s.id === run?.current_step_id)
      ?? snap?.steps.find((s) => s.status === 'running' || s.status === 'waiting_input' || s.status === 'failed')
      ?? null,
  );
  const live = $derived(run ? runIsLive(run.status) : false);
  const failed = $derived(run?.status === 'failed');
  const busy = $derived(run ? flowControlsPending.has(run.id) : false);
  let collapsed = $state(untrack(() => viewport.isPhone || viewport.isShort));

  function openMonitor(tab?: MonitorTab): void {
    if (run && tab) threadFlows.setTab(run.id, tab);
    threads.setInspectorTab('flow');
  }

  /** The tab strip can be far above the tail of a long conversation. */
  async function backToOverview(id: string): Promise<void> {
    flowRunState.show(id, 'run');
    await tick();
    const root = document.getElementById('flow-factory-' + id);
    root?.closest('.rt-scroll')?.scrollTo({ top: 0 });
    root?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.focus({ preventScroll: true });
  }

  /** A stage chip reads that stage in the story below (FlowStory); one not reached yet opens Steps. */
  async function showStage(id: string): Promise<void> {
    if (run) flowRunState.show(run.id, 'history');
    await tick();
    const el = document.getElementById(`flow-story-stage-${id}`);
    if (el) el.scrollIntoView({ block: 'start', behavior: scrollBehavior() });
    else openMonitor('agents');
  }

  function moreMenu(e: MouseEvent): void {
    const target = run;
    if (!target) return;
    const step = current;
    const spec = step && target.config.steps.find((s) => s.key === step.step_key);
    const items: MenuItem[] = [];
    if (checks?.needsYou) items.push({ label: 'Checklist', icon: 'listCheck', hint: String(checks.needsYou), action: () => openMonitor('checklist') });
    if (counts?.openQuestions) items.push({ label: 'Questions', icon: 'help', hint: String(counts.openQuestions), action: () => openMonitor('questions') });
    if (failed && hasFlowReply(target)) {
      items.push({
        label: 'Use last reply', icon: 'download',
        title: 'Import this thread’s last JSON report into the failed step, then continue',
        action: () => void controlFlow(target, 'resume', { adoptReply: true }),
      });
    }
    if ((live || failed) && step && step.status !== 'completed' && step.status !== 'skipped' && spec?.skippable) {
      items.push({ label: 'Skip step…', title: step.title, icon: 'stepOver', danger: true, action: () => void controlFlow(target, 'skip_step', { step }) });
    }
    if (live || failed) items.push({ label: failed ? 'Discard…' : 'Cancel flow…', icon: 'stop', danger: true, action: () => void controlFlow(target, 'cancel') });
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }
</script>

{#if run && snap && counts}
  {@const activeRun = run}
  <section class="tfb" aria-label="Flow: {run.preset_name}" data-testid="thread-flow-banner">
    <GoalSummary name="Flow goal" objective={run.goal?.trim() || run.prompt || run.title}
      progress={current?.title} waiting={waiting ? 'Needs you' : null}
      action={workers || locks ? [workers + ' active', locks && locks + ' waiting'].filter(Boolean).join(' · ') : undefined} onaction={() => openMonitor('agents')} />
    <div class="tfb-row">
      <button type="button" class="icon-btn" aria-expanded={!collapsed} aria-label={collapsed ? 'Expand flow' : 'Collapse flow'} title={collapsed ? 'Expand flow' : 'Collapse flow'} onclick={() => (collapsed = !collapsed)}>
        <Icon name={collapsed ? 'chevronRight' : 'chevronDown'} size={12} />
      </button>
      {#if flowRunState.viewFor(run.id) === 'chat'}
        <button type="button" class="btn small ghost" aria-label="Back to run overview" title="Back to run overview" data-testid="thread-flow-back" onclick={() => void backToOverview(activeRun.id)}>
          <Icon name="chevronLeft" size={13} />Overview
        </button>
      {:else}
        <strong class="tfb-name ellipsis" title={run.title}>{run.preset_name}</strong>
      {/if}
      <span class="tfb-counts ellipsis num" data-testid="thread-flow-counts">
        {[checks?.total && checks.passed + '/' + checks.total + ' checks passed', counts.tasks && counts.done + '/' + counts.tasks + ' tasks done', counts.reviewing && counts.reviewing + ' reviewing', counts.openQuestions && plural(counts.openQuestions, 'open question')].filter(Boolean).join(' · ')}
      </span>
      {#if run.error_message}
        <button type="button" class="btn small ghost tfb-error" data-testid="thread-flow-error" aria-label="{runMeta(run.status).label}: Open flow details" title={run.error_message} onclick={() => openMonitor('summary')}>
          <FlowBadge meta={runMeta(run.status)} testid="thread-flow-status" />
          <span class="tfb-error-message ellipsis">{run.error_message}</span>
        </button>
      {:else}
        <FlowBadge meta={runMeta(run.status)} testid="thread-flow-status" />
      {/if}
      {#if waiting > 0}
        <button
          type="button"
          class="btn small ghost tfb-alert"
          data-testid="thread-flow-questions-alert"
          aria-label={plural(waiting, 'thing waiting for you', 'things waiting for you')}
          title={[checks?.needsYou && plural(checks.needsYou, 'check needs', 'checks need') + ' you', counts.openQuestions && plural(counts.openQuestions, 'open question')].filter(Boolean).join(' · ')}
          onclick={() => openMonitor(checks?.needsYou ? 'checklist' : 'questions')}
        ><Icon name="help" size={12} /><span class="num">{waiting}</span></button>
      {/if}
      {#if run.status === 'paused'}
        <button type="button" class="icon-btn" disabled={busy} aria-label="Resume flow" title="Resume flow" data-testid="thread-flow-resume" onclick={() => void controlFlow(activeRun, 'resume')}><Icon name="play" size={13} /></button>
      {:else if live}
        <button type="button" class="icon-btn" disabled={busy} aria-label="Pause flow" title="Pause flow" data-testid="thread-flow-pause" onclick={() => void controlFlow(activeRun, 'pause')}><Icon name="pause" size={13} /></button>
      {:else if failed}
        <button type="button" class="btn small ghost tfb-retry" disabled={busy} data-testid="thread-flow-retry" aria-label="Continue flow" title="Retry the failed step with a fresh budget" onclick={() => void controlFlow(activeRun, 'resume')}>
          <span class="tfb-action-label">Continue</span><span class="tfb-action-icon"><Icon name="play" size={14} /></span>
        </button>
      {/if}
      <button type="button" class="btn small ghost tfb-monitor" aria-label="Open Flow Monitor" title="Open Flow Monitor" data-testid="thread-flow-open-monitor" onclick={() => openMonitor()}>
        <span class="tfb-action-label">Monitor</span><span class="tfb-action-icon"><Icon name="split" size={14} /></span>
      </button>
      {#if live || failed || waiting}
        <button type="button" class="icon-btn" disabled={busy} aria-haspopup="menu" aria-label="More flow actions" title="More flow actions" data-testid="thread-flow-more" onclick={moreMenu}><Icon name="more" size={13} /></button>
      {/if}
    </div>
    {#if !collapsed}
      <ol class="tfb-steps" aria-label="Phases">
        {#each stages?.shown ?? [] as s (s.id)}
          {@const sm = stepMeta(s.status)}
          <li>
            <button
              type="button"
              class="btn small ghost tfb-step"
              aria-current={s.id === current?.id ? 'step' : undefined}
              aria-label="{s.title} · {sm.label}"
              title="{s.title} · {sm.label}"
              onclick={() => showStage(s.id)}
            >
              {#if s.status === 'completed'}<span class="done"><Icon name="check" size={12} /></span>
              {:else if s.status === 'pending'}<span class="pending" aria-hidden="true"></span>{/if}
              <span class="ellipsis">{s.title}{s.iteration > 0 && (s.status === 'running' || s.status === 'waiting_input') ? ' · ' + (s.step_key === 'perf_scan' ? 'pass ' : 'round ') + s.iteration : ''}</span>
              {#if s.status !== 'completed' && s.status !== 'pending'}<FlowBadge meta={sm} />{/if}
            </button>
          </li>
        {/each}
        {#if stages?.dropped.length}
          <li>
            <button
              type="button"
              class="btn small ghost tfb-step"
              data-testid="thread-flow-stages-dropped"
              title={stages.dropped.map((s) => `${s.title}: ${s.output_summary || 'skipped'}`).join('\n')}
              onclick={() => openMonitor('agents')}
            >{stages.dropped.length} not needed</button>
          </li>
        {/if}
      </ol>
    {/if}
  </section>
{/if}

<style>
  .tfb {
    container: flow-banner / inline-size;
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 6px 10px 0;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .tfb-row {
    display: flex;
    align-items: center;
    gap: 4px;
    min-inline-size: 0;
  }
  .tfb-name {
    flex: 0 1 auto;
    min-inline-size: 0;
    max-inline-size: 180px;
    font-weight: 600;
  }
  .tfb-counts {
    flex: 1 1 0;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tfb-error {
    flex: 0 0 auto;
    padding-inline: 2px;
    color: var(--danger);
  }
  .tfb-error-message {
    max-inline-size: 140px;
    font-size: var(--fs-xs);
  }
  .tfb-alert {
    color: var(--warning);
  }
  .tfb-retry {
    color: var(--accent-text);
  }
  .tfb-action-icon {
    display: none;
  }
  .tfb-steps {
    display: flex;
    gap: 4px;
    margin: 0;
    padding: 0;
    list-style: none;
    overflow-x: auto;
  }
  .tfb-steps > li {
    flex: 0 0 auto;
    max-inline-size: 100%;
    min-inline-size: 0;
  }
  .tfb-step {
    max-inline-size: 100%;
    color: var(--text-dim);
  }
  .tfb-step .done { display: flex; color: var(--success); }
  .tfb-step .pending { inline-size: 8px; block-size: 8px; border-radius: 50%; border: 1px solid var(--text-dim); flex-shrink: 0; }
  .tfb :global(.badge) { max-inline-size: none; }
  .tfb :global(.badge-label) { flex: none; }
  .tfb-step[aria-current='step'] {
    background: var(--sel-fill);
    color: var(--text);
  }
  @container flow-banner (max-width: 440px) {
    .tfb-counts,
    .tfb-error-message {
      display: none;
    }
    .tfb-name {
      flex: 1 1 auto;
    }
  }
  @container flow-banner (max-width: 340px) {
    .tfb-row {
      gap: 2px;
    }
    .tfb-action-label {
      display: none;
    }
    .tfb-action-icon {
      display: inline-flex;
    }
  }
  @media (pointer: coarse) {
    .tfb-row > button,
    .tfb-step {
      min-block-size: var(--hit-min);
    }
    .tfb-row > :global(.icon-btn),
    .tfb-monitor,
    .tfb-retry {
      min-inline-size: var(--hit-min);
    }
  }
</style>
