<script module lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  const RADAR_FULL_FMT = getDateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'medium' });
  const fmtRadarTime = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? '' : RADAR_FULL_FMT.format(d); };
</script>

<script lang="ts">
  // Unified "Fires next" radar + one-click "Pause all automations…" kill switch
  // across workspace scheduled tasks and personal agent routines (E-15).
  import { untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { router } from '../../lib/router.svelte';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { scheduledTasks } from '../../lib/stores/scheduledTasks.svelte';
  import { scheduledTasksApi } from '../../lib/api/scheduledTasks';
  import { toasts } from '../../lib/toast.svelte';
  import type { ScheduledTask } from '../../lib/api/types';
  import { buildFiresNext, countActiveAutomations } from './firesNext';

  interface Props {
    wsId: string;
    tasks: readonly ScheduledTask[];
    onopentask: (id: string) => void;
  }
  let { wsId, tasks, onopentask }: Props = $props();

  let pausingAll = $state(false);
  let showAll = $state(false);
  /** Per-workspace load state: prevents an infinite reload loop when a
   *  workspace has 0 agents or when loading fails (Perf #149 / Codex UX #139). */
  let agentState = $state<'uninitialized' | 'loading' | 'ready' | 'error'>('uninitialized');
  let agentStateWs = $state<string | null>(null);
  let agentLoadError = $state<string | null>(null);
  let agentLoadSeq = 0;

  async function loadWsAgents(id: string): Promise<void> {
    const seq = ++agentLoadSeq;
    agentStateWs = id;
    agentState = 'loading';
    agentLoadError = null;
    await personalAgents.loadAgents(id);
    if (seq !== agentLoadSeq || wsId !== id) return;
    const err = personalAgents.agentsError;
    agentLoadError = err;
    agentState = err ? 'error' : 'ready';
  }

  // Live run events keep task status and routine next-runs current while the
  // list (and so this radar) is on screen.
  $effect(() => scheduledTasks.watch());
  $effect(() => personalAgents.watch());

  $effect(() => {
    const id = wsId;
    if (!id) {
      agentLoadSeq++;
      agentStateWs = null;
      agentState = 'uninitialized';
      agentLoadError = null;
      return;
    }
    if (agentStateWs === id && agentState !== 'uninitialized') return;
    untrack(() => {
      void loadWsAgents(id);
    });
  });

  const wsAgents = $derived(personalAgents.agents.filter((a) => a.workspace_id === wsId));
  const upcoming = $derived(buildFiresNext(tasks, wsAgents, personalAgents.schedulesByAgent));
  const agentsLoadError = $derived(agentStateWs === wsId ? agentLoadError : null);
  // Tasks and routines have independent reads. A task alone isn't cached routine data.
  const hasCachedRoutine = $derived(upcoming.some((item) => item.kind === 'routine'));
  const active = $derived(countActiveAutomations(scheduledTasks.listError ? [] : tasks, agentsLoadError ? [] : wsAgents, personalAgents.schedulesByAgent));

  async function pauseAll(): Promise<void> {
    if (pausingAll || scheduledTasks.loadingList || active.total === 0) return;
    // Freeze exactly the scope we're confirming, even if a retry lands while the dialog is open.
    const id = wsId;
    const tasksOnly = !!agentsLoadError;
    const agentsOnly = !!scheduledTasks.listError;
    const taskIds = agentsOnly ? [] : tasks.filter((t) => t.enabled).map((t) => t.id);
    const agentIds = tasksOnly ? [] : wsAgents.filter((a) => a.enabled).map((a) => a.id);
    const parts: string[] = [];
    if (active.tasks > 0) parts.push(`${active.tasks} scheduled ${active.tasks === 1 ? 'task' : 'tasks'}`);
    if (active.agents > 0) parts.push(`${active.agents} personal ${active.agents === 1 ? 'agent' : 'agents'}`);
    pausingAll = true;
    try {
      const ok = await confirmer.ask(
        `Pause ${parts.join(' and ')} in this workspace? ${tasksOnly ? 'Personal agents couldn’t be loaded and are not included.' : agentsOnly ? 'Scheduled tasks couldn’t be loaded and are not included.' : 'Scheduled runs and agent routines will stop firing until you resume them individually.'}`,
        { title: tasksOnly ? 'Pause scheduled tasks?' : agentsOnly ? 'Pause personal agents?' : 'Pause all automations?', confirmLabel: tasksOnly ? 'Pause tasks' : agentsOnly ? 'Pause agents' : 'Pause all', danger: true },
      );
      if (!ok || id !== wsId) return;
      // Every write is tried (one failure must not hide the rest), then the
      // task list reloads ONCE; agents update in place from each PATCH reply.
      const results = await Promise.allSettled([
        ...taskIds.map((taskId) => scheduledTasksApi.update(taskId, { enabled: false })),
        ...agentIds.map((agentId) => personalAgents.update(agentId, { enabled: false })),
      ]);
      if (id && id === wsId) void scheduledTasks.loadList(id);
      if (id !== wsId) return;
      const failed = results.filter((r) => r.status === 'rejected').length;
      if (failed === 0) toasts.success(tasksOnly ? 'Paused scheduled tasks' : agentsOnly ? 'Paused personal agents' : 'Paused all automations', `${results.length} paused.`);
      else toasts.error(`${failed} of ${results.length} couldn’t be paused`, 'They are still enabled. Try again, or pause them one by one.');
    } finally { pausingAll = false; }
  }
  function openItem(item: (typeof upcoming)[number]): void {
    if (item.kind === 'task') onopentask(item.id.slice('task:'.length));
    else router.go(item.route);
  }
</script>

{#if upcoming.length > 0 || active.total > 0 || agentsLoadError}
  <section class="radar" aria-label="Fires next" data-testid="fires-next-radar">
    {#if upcoming.length || active.total}
    <div class="radar-head">
      <Icon name="clock" size={13} />
      <h3>Fires next</h3>
      <!-- The tasks are listed right below: say what fires first, fold the rest. -->
      <span class="radar-count" dir="auto">{#if upcoming.length}<button type="button" class="radar-first" onclick={() => openItem(upcoming[0])}>{upcoming[0].title}</button> · <RelTime long iso={upcoming[0].nextAt} />{:else if !agentsLoadError}No upcoming runs scheduled{/if}</span>
      <span class="grow"></span>
      {#if active.total > 0}
        <button
          type="button"
          class="btn small danger"
          disabled={pausingAll || scheduledTasks.loadingList || agentState === 'loading' || personalAgents.loadingAgents}
          onclick={() => void pauseAll()}
          title={agentsLoadError ? 'Pause every enabled scheduled task in this workspace' : scheduledTasks.listError ? 'Pause every enabled personal agent in this workspace' : 'Pause every enabled scheduled task and personal agent in this workspace'}
          data-testid="pause-all-automations"
        >
          <Icon name="pause" size={12} /> {pausingAll ? 'Pausing…' : agentsLoadError ? 'Pause scheduled tasks…' : scheduledTasks.listError ? 'Pause personal agents…' : 'Pause all automations…'}
        </button>
      {/if}
    </div>
    {/if}
    {#if agentsLoadError}
      <LoadState what="personal agent routines" variant="compact" error={agentsLoadError} empty={!hasCachedRoutine} onretry={() => void loadWsAgents(wsId)} />
    {/if}
    {#if upcoming.length > 1}
      <button type="button" class="radar-more" aria-expanded={showAll} onclick={() => (showAll = !showAll)}>{showAll ? 'Hide upcoming' : `Next ${upcoming.length} upcoming`}</button>
    {/if}
    {#if showAll && upcoming.length > 1}
      <ul class="radar-list">
        {#each upcoming as item (item.id)}
          <li>
            <button
              type="button"
              class="radar-item"
              onclick={() => openItem(item)}
            >
              <Badge label={item.kind === 'task' ? 'Task' : 'Agent'} tone={item.kind === 'task' ? 'neutral' : 'accent'} />
              <span class="radar-title" dir="auto">{item.title}</span>
              <span class="radar-sub" dir="auto">{item.subtitle}</span>
              <span class="grow"></span>
              <span class="radar-when" title={fmtRadarTime(item.nextAt)}><RelTime long iso={item.nextAt} /></span>
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  </section>
{/if}

<style>
  .radar {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-block-end: 14px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .radar-head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    color: var(--text-dim);
  }
  .radar-first {
    padding: 0;
    border: 0;
    background: none;
    font: inherit;
    color: var(--accent-text);
    cursor: pointer;
  }
  .radar-more {
    align-self: flex-start;
    padding: 0;
    border: 0;
    background: none;
    cursor: pointer;
    font-size: var(--fs-s);
    color: var(--accent-text);
  }
  .radar-head h3 {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .radar-count {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .grow { flex: 1; }
  .radar-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .radar-item {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .radar-item:hover {
    background: var(--hover);
  }
  .radar-item:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }
  .radar-title {
    font-weight: 500;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .radar-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .radar-when {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
</style>
