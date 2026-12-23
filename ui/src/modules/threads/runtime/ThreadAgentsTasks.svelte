<script lang="ts">
  // The right panel's More › Background tasks: the focused runtime thread's commands
  // and timers (agentTasks.ts; subagents are not listed here) — running
  // first with live step/log preview and elapsed time, finished folded below.
  // Clicking any row drills down to inspect its prompt/command, live tool steps,
  // streaming stdout/stderr logs and final output.
  import { backgroundTasks } from './backgroundTasks';
  import { tick, untrack } from 'svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { IconName } from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { now } from '../../../lib/stores/now.svelte';
  import Markdown from '../../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import { threads } from '../threadsStore.svelte';
  import { agentTasks, taskElapsed, type AgentTask } from './agentTasks';
  import { isSubagentTask } from './liveStatus';
  import RuntimeTaskOutput from './RuntimeTaskOutput.svelte';
  import RuntimeTaskStop from './RuntimeTaskStop.svelte';
  import RuntimeWorkRow from './RuntimeWorkRow.svelte';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { subagentChildren } from './timeline';

  let { sessionId }: { sessionId: string } = $props();

  /** Finished tasks shown when the fold opens (newest first). */
  const FINISHED_SHOWN = 8;
  let showAllFinished = $state(false);
  const p = $derived(runtimeViews.projections[sessionId] ?? null);
  /** Commands and timers only: subagents — threads, the provider's own,
   *  swarm members — are in the timeline's row and the details' Subagents. */
  const tasks = $derived.by(() => {
    const all = agentTasks(
      p?.items ?? [],
      backgroundTasks(p, runtimeThreads.get(sessionId)),
      { output: p?.output ?? {} },
    );
    return { running: all.running.filter((t) => !isSubagentTask(t)), finished: all.finished.filter((t) => !isSubagentTask(t)) };
  });
  const childrenMap = $derived(subagentChildren(p?.items ?? []));
  const any = $derived(tasks.running.length + tasks.finished.length > 0);
  const nowMs = $derived(tasks.running.length ? now() : Date.now());

  let expandedIds = $state<Record<string, boolean>>({});
  let attemptedHydration = new Set<string>();
  let lastSessionId = untrack(() => sessionId);
  $effect(() => {
    if (sessionId !== lastSessionId) {
      lastSessionId = sessionId;
      expandedIds = {};
      attemptedHydration = new Set<string>();
    }
  });
  function toggleExpand(id: string): void {
    expandedIds = { ...expandedIds, [id]: !expandedIds[id] };
  }

  // Hydrate omitted command details only when a row is expanded.
  $effect(() => {
    const allRows = [...tasks.running, ...tasks.finished];
    for (let i = 0; i < allRows.length; i++) {
      const r = allRows[i];
      if (!expandedIds[r.id]) continue;
      if (r.itemId) {
        const hKey = `${sessionId}:${r.itemId}`;
        if (r.detailOmitted) {
          void runtimeViews.ensureItemDetail(sessionId, r.itemId);
        } else if (!r.prompt && !r.output && !r.error && r.status !== 'running' && !attemptedHydration.has(hKey)) {
          attemptedHydration.add(hKey);
          void runtimeViews.ensureItemDetail(sessionId, r.itemId, { force: true });
        }
      }
    }
  });

  let el = $state<HTMLElement | null>(null);
  const revealed = untrack(() => threads.agentsTasksReveal);
  $effect(() => {
    if (threads.agentsTasksReveal <= revealed) return;
    void tick().then(() => {
      el?.scrollIntoView({ block: 'nearest' });
      el?.focus({ preventScroll: true });
    });
  });

  /** An agent works; a command or a timer runs. */
  const statusLabel = (t: AgentTask): string => (t.status === 'running' && (t.kind === 'agent' || t.childSessionId) ? 'Working' : STATUS[t.status].label);
  const STATUS: Record<AgentTask['status'], { icon: IconName; label: string }> = {
    queued: { icon: 'clock', label: 'Queued' },
    running: { icon: 'dot', label: 'Running' },
    'needs-you': { icon: 'bell', label: 'Needs you' },
    done: { icon: 'check', label: 'Done' },
    failed: { icon: 'warning', label: 'Failed' },
    stopped: { icon: 'stop', label: 'Stopped' },
  };

  function kindIcon(kind: string): IconName {
    if (kind === 'timer') return 'clock';
    return 'terminal';
  }
</script>

{#snippet row(t: AgentTask)}
  {@const e = taskElapsed(t, nowMs)}
  {@const open = Boolean(expandedIds[t.id])}
  {@const subLine = [t.sublabel, t.stepSummary].filter(Boolean).join(' · ')}
  {@const activity = open && t.itemId ? (childrenMap.get(t.itemId) ?? []) : []}
  {@const liveOut = (t.itemId ? (runtimeViews.liveOutput.get(sessionId)?.[t.itemId] ?? p?.output?.[t.itemId]) : null) || t.output}
  {@const detailKey = t.itemId ? `${sessionId}:${t.itemId}` : ''}
  {@const detailLoading = Boolean(detailKey && runtimeViews.loadingItem[detailKey])}
  {@const detailError = detailKey ? (runtimeViews.itemError[detailKey] ?? null) : null}
  <li
    class="tat-item"
    class:failed={t.status === 'failed'}
    class:expanded={open}
    data-testid="agents-tasks-row"
    data-status={t.status}
    data-kind={t.kind}
  >
    <div class="tat-line">
    <button
      type="button"
      class="tat-row-btn"
      aria-expanded={open}
      onclick={() => toggleExpand(t.id)}
      data-testid="agents-tasks-toggle"
    >
      <span class="tat-main">
        {#if t.status === 'running'}
          <span class="spinner" aria-hidden="true"></span>
        {:else}
          <Icon name={STATUS[t.status].icon} size={12} />
        {/if}
        <Icon name={kindIcon(t.kind)} size={12} />
        <span class="ellipsis" dir="auto" title={t.label}>{t.label}</span>
        <span class="tat-meta">
          {statusLabel(t)}{e ? ` · ${e}` : ''}
        </span>
        <span class="tat-chev" aria-hidden="true">
          <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
        </span>
      </span>
      {#if subLine}
        <span class="tat-sub ellipsis" dir="auto" title={subLine}>{subLine}</span>
      {/if}
    </button>
    <!-- A sibling of the row's button (a button never nests in one). -->
    <RuntimeTaskStop part="button" {sessionId} task={t} />
    </div>
    <RuntimeTaskStop part="note" {sessionId} task={t} />

    {#if open}
      <div class="tat-detail" data-testid="agents-tasks-detail">
        {#if detailLoading || detailError}
          <LoadState
            variant="compact"
            what="task details"
            loading={detailLoading}
            error={detailError}
            empty
            rows={1}
            onretry={t.itemId ? () => void runtimeViews.ensureItemDetail(sessionId, t.itemId!, { force: true }) : undefined}
          />
        {/if}

        {#if t.prompt}
          <p class="tat-sec-label">{t.kind === 'command' ? 'Command' : t.kind === 'timer' ? 'Schedule' : 'Task'}</p>
          <pre class="tat-prompt" dir="auto">{t.prompt}</pre>
        {/if}

        {#if activity.length > 0}
          <p class="tat-sec-label">Activity ({activity.length})</p>
          <div class="tat-activity">
            {#each activity as a (a.id)}
              {#if a.type === 'assistant_message'}
                <div class="tat-md" dir="auto"><Markdown md={a.text} /></div>
              {:else}
                <RuntimeWorkRow
                  {sessionId}
                  item={a}
                  output={runtimeViews.liveOutput.get(sessionId)?.[a.id] ?? p?.output?.[a.id]}
                />
              {/if}
            {/each}
          </div>
        {/if}

        {#if t.error}
          <div class="tat-sec-row">
            <p class="tat-sec-label">Error</p>
            <button type="button" class="icon-btn tat-copy" aria-label="Copy error logs" title="Copy logs" onclick={() => void copyWithToast(t.error ?? '', 'Copied logs')}>
              <Icon name="copy" size={12} />
            </button>
          </div>
          <pre class="tat-log is-error" dir="auto">{t.error}</pre>
        {:else if liveOut}
          <div class="tat-sec-row">
            <p class="tat-sec-label">Output</p>
            <button type="button" class="icon-btn tat-copy" aria-label="Copy task logs" title="Copy logs" onclick={() => void copyWithToast(liveOut, 'Copied logs')}>
              <Icon name="copy" size={12} />
            </button>
          </div>
          <pre class="tat-log" dir="ltr">{liveOut}</pre>
        {:else if activity.length === 0 && !t.prompt && !t.taskId}
          <p class="tat-empty-note">
            {t.kind === 'timer'
              ? 'Scheduled timer — resumes thread automatically when due.'
              : t.status === 'running'
                ? 'Running in background — waiting for live steps or output…'
                : 'Completed with no captured output.'}
          </p>
        {/if}

        <!-- The launch call's output is only "running in background with ID …":
             the command's own output comes from disk. -->
        {#if t.taskId && runtimeThreads.get(sessionId)?.provider === 'claude'}
          <RuntimeTaskOutput {sessionId} taskId={t.taskId} live={t.status === 'running'} />
        {/if}
      </div>
    {/if}
  </li>
{/snippet}

{#if any}
  <section
    class="tat"
    aria-label="Background tasks"
    data-testid="thread-agents-tasks"
    tabindex="-1"
    bind:this={el}
  >
    <h3 class="tat-head">
      Background tasks
      {#if tasks.running.length}<span class="tat-count">{tasks.running.length} running</span>{/if}
    </h3>
    {#if tasks.running.length}
      <ul class="tat-list">{#each tasks.running as t (t.id)}{@render row(t)}{/each}</ul>
    {/if}
    {#if tasks.finished.length}
      {@const visibleFinished = showAllFinished ? tasks.finished : tasks.finished.slice(0, FINISHED_SHOWN)}
      <details class="tat-done">
        <summary>{tasks.finished.length} finished</summary>
        <ul class="tat-list">{#each visibleFinished as t (t.id)}{@render row(t)}{/each}</ul>
        {#if tasks.finished.length > FINISHED_SHOWN}
          <button
            type="button"
            class="btn small ghost tat-more"
            onclick={() => (showAllFinished = !showAllFinished)}
            data-testid="thread-agents-tasks-more"
          >
            {showAllFinished ? 'Show fewer' : `Show all (${tasks.finished.length})`}
          </button>
        {/if}
      </details>
    {/if}
  </section>
{:else}
  <EmptyState variant="panel" icon="terminal" title="No background tasks" body="Commands and timers the agent leaves running show here." />
{/if}

<style>
  .tat {
    flex-shrink: 0;
    padding-block: 8px;
    padding-inline: 10px;
    border-block-end: 1px solid var(--border);
  }
  .tat:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .tat-head {
    display: flex;
    align-items: baseline;
    gap: 8px;
    margin: 0 0 4px;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .tat-count {
    font-weight: 400;
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .tat-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .tat-item {
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
    border-radius: var(--radius-s);
  }
  .tat-item.expanded {
    background: var(--surface-2);
  }
  .tat-line {
    display: flex;
    align-items: flex-start;
    gap: 4px;
    min-inline-size: 0;
  }
  .tat-line > :global(.tst-btn),
  .tat-line > :global(.tst-busy) {
    margin-block-start: 2px;
    margin-inline-end: 4px;
  }
  .tat-row-btn {
    appearance: none;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
    padding-block: 4px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1;
    inline-size: 100%;
    min-inline-size: 0;
  }
  .tat-row-btn:hover {
    background: var(--hover);
  }
  .tat-row-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .tat-item.failed .tat-row-btn {
    color: var(--danger);
  }
  .tat-main {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    min-block-size: 20px;
    font-size: var(--fs-s);
  }
  .tat-main .ellipsis {
    flex: 1;
    min-inline-size: 0;
  }
  .tat-main .spinner {
    --spinner-size: 11px;
  }
  .tat-meta {
    flex-shrink: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .tat-more {
    margin-block-start: 4px;
  }
  .tat-chev {
    flex-shrink: 0;
    display: inline-flex;
    color: var(--text-dim);
  }
  .tat-sub {
    padding-inline-start: 28px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    min-inline-size: 0;
  }
  .tat-detail {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block: 4px 8px;
    padding-inline: 12px 8px;
    margin-inline-start: 14px;
    border-inline-start: 2px solid var(--border);
    min-inline-size: 0;
  }
  .tat-sec-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    margin-block-start: 4px;
  }
  .tat-sec-row .tat-sec-label {
    margin: 0;
  }
  .tat-copy {
    opacity: 0.7;
  }
  .tat-copy:hover {
    opacity: 1;
  }
  .tat-sec-label {
    margin: 4px 0 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .tat-prompt,
  .tat-log {
    margin: 0;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--surface);
    border: 1px solid var(--border);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-block-size: 160px;
    overflow-y: auto;
  }
  .tat-log.is-error {
    color: var(--danger);
    border-color: var(--danger);
  }
  .tat-activity {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
    max-block-size: 200px;
    overflow-y: auto;
  }
  .tat-md {
    min-inline-size: 0;
    font-size: var(--fs-s);
    color: var(--text);
    max-block-size: 180px;
    overflow-y: auto;
  }
  .tat-empty-note {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .tat-done > summary {
    padding-block: 4px;
    color: var(--text-dim);
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .tat-done > summary:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
</style>
