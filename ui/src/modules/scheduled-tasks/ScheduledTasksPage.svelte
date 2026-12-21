<script lang="ts">
  import { tick, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { runStatus } from '../../lib/status';
  import { plural } from '../../lib/plural';
  import Badge from '../../lib/components/Badge.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import AutomateGuideButton from '../../lib/components/AutomateGuideButton.svelte';
  import CustomizeViewButton from '../../lib/components/CustomizeViewButton.svelte';
  import type { ViewCustomization } from '../../lib/stores/pagePrefs.svelte';
  import { AUTOMATE_TASKS_TABS } from '../../lib/automateTasksTabs';
  import AutomateGuide from '../../lib/components/LazyAutomateGuide.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { confirmOutward, confirmRunAndDeliver, destWho, savedDestWhere } from '../../lib/confirmOutward';
  import { cadenceLabel } from '../../lib/cadence';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { scheduledTasks } from '../../lib/stores/scheduledTasks.svelte';
  import { scheduledTasksPort } from '../../lib/uiCommands/scheduled';
  import { scheduledTasksApi } from '../../lib/api/scheduledTasks';
  import { router } from '../../lib/router.svelte';
  import { registry, type Command } from '../../lib/commands.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { rememberSelection } from '../../lib/lastSelection';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { events } from '../../lib/events.svelte';
  import { announce, focusAppContent } from '../../lib/announce.svelte';
  import type { ScheduledTask, ScheduledTaskRun } from '../../lib/api/types';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { api } from '../../lib/api/client';
  import { disconnected, competitors } from './recovery';
  import type { Integration, EmailSenderResp } from '../../lib/api/types';
  import { taskDefinition } from './taskEdits';
  import { convertOutcome } from './convertOutcome';
  import { runReason, runSummary } from './runRow';
  import { fireLabel } from './firePreview';
  import { destLabel, destTitle } from './destLabel';
  const FiresNextRadarLazy = lazyComponent(() => import('./FiresNextRadar.svelte'));
  import Notice from '../../lib/components/Notice.svelte';
  import type TaskForm from './TaskForm.svelte';
  import { hasStarter } from '../../lib/firstRun/starter';
  import { hasTaskDraft } from './actionDraft';
  const TaskFormLazy = lazyComponent(() => import('./TaskForm.svelte'));
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const TaskReportModal = lazyComponent(() => import('./TaskReportModal.svelte'));
  import ScheduledTasksHeader from './ScheduledTasksHeader.svelte';

  const automateView = {
    pageId: 'personal-agents',
    actions: [
      { id: 'new', label: 'New' },
      { id: 'routines', label: 'Routines' },
      { id: 'history', label: 'History' },
    ],
    defaultActions: ['new', 'routines', 'history'],
    views: AUTOMATE_TASKS_TABS,
    fallbackView: 'agents',
  } satisfies ViewCustomization;

  let creating = $state(false);
  let editId = $state<string | null>(null);
  let formBusy = $state(false);
  let taskForm = $state<ReturnType<typeof TaskForm> | null>(null);
  let expandedId = $state<string | null>(null);
  // Load on an explicit edit or a staged handoff. The form consumes its
  // own drafts once mounted, including subsequent same-workspace handoffs.
  let formRequested = $state(false);
  let opening = $state.raw<{ workspace:string; task?:ScheduledTask } | null>(null);
  $effect(() => {
    const id = ws.currentId;
    if (router.module !== 'scheduled-tasks' || !id) {
      opening = null;
      return;
    }
    if (hasStarter('scheduled-tasks') || hasTaskDraft()) formRequested = true;
    if (!opening || !taskForm) return;
    const request = opening;
    opening = null;
    if (request.workspace !== id || !canEdit || editId || creating) return;
    untrack(() => request.task ? taskForm?.startEdit(request.task) : taskForm?.startCreate());
  });
  // Agent UI control (lib/uiCommands/scheduled.ts) expands a task's runs.
  $effect(() => scheduledTasksPort.bind({ expand: (id) => (expandedId = id) }));

  // The URL carries the task whose runs are open (`#/scheduled-tasks/<id>`), so
  // a reload / share / notification lands on it. Route → page: a link (or
  // Back/Forward) expands that task's runs and scrolls it into view; page →
  // route: expanding / collapsing rewrites the URL in place.
  $effect(() => {
    const [mod, id] = router.parts;
    if (mod !== 'scheduled-tasks') return;
    if (!id) { expandedId = null; pendingScrollId = null; return; }
    if (id === 'agents' || id === 'rooms') {
      untrack(() => router.replace(id === 'rooms' ? 'personal-agents/rooms' : 'personal-agents/agents'));
      return;
    }
    untrack(() => { if (id !== expandedId) expandLinked(id); });
  });
  /** Cold-link scroll target waiting for the workspace task list to settle. */
  let pendingScrollId = $state<string | null>(null);
  let listSettledWs = $state<string | null>(null);
  function expandLinked(id: string): void {
    expandedId = id;
    pendingScrollId = id;
  }
  $effect(() => {
    const id = pendingScrollId;
    const workspace = ws.currentId;
    if (!id || !workspace || listSettledWs !== workspace || scheduledTasks.loadingList) return;
    if (!list.some((t) => t.id === id)) {
      if (!scheduledTasks.listError) pendingScrollId = null;
      return;
    }
    void tick().then(() => {
      if (pendingScrollId !== id || expandedId !== id || ws.currentId !== workspace) return;
      // The first workspace list load clears the previous run history.
      void scheduledTasks.loadRuns(id);
      document.querySelector(`[data-task-id="${CSS.escape(id)}"]`)?.scrollIntoView({ block: 'nearest' });
      pendingScrollId = null;
    });
  });
  let routedId: string | null = null;
  $effect(() => {
    const id = expandedId;
    if (id) rememberSelection('scheduled-tasks', id);
    const was = routedId;
    routedId = id;
    if (!id && !was) return;
    untrack(() => {
      const sub = router.parts[1] ?? null;
      if (sub === 'agents' || sub === 'rooms') return;
      if (router.module === 'scheduled-tasks' && sub !== id) router.replace(id ? `scheduled-tasks/${id}` : 'scheduled-tasks');
    });
  });

  let converting = $state(false);
  /** Task ids with a "Run now" in flight — per row, so one run never freezes the list. */
  let runningIds = $state<Record<string, boolean>>({});

  let report = $state<{ taskId: string; runId: string; taskName: string } | null>(null);

  // Set after a successful "Convert to workflow" — surfaces a link that opens
  // the new workflow (`#/workflows/<id>`).
  let convertedWfId = $state<string | null>(null);

  const canEdit = $derived(ws.myRole !== 'viewer'); // mutation routes need Editor+
  const isPageActive = usePageActive();

  // Keyed on the workspace ONLY: the loaders read store state synchronously
  // (`loadPresets` checks `presets.length`), which would otherwise subscribe
  // this effect — the presets landing then re-ran it and fired a second list
  // load that silently replaced a failed load's "Couldn’t load" + Retry.
  $effect(() => {
    const id = ws.currentId;
    convertedWfId = null;
    if (!id) { listSettledWs = null; return; }
    untrack(() => {
      listSettledWs = null;
      void scheduledTasks.loadList(id).finally(() => { if (ws.currentId === id) listSettledWs = id; });
      void scheduledTasks.loadPresets();
    });
  });

  const list = $derived(scheduledTasks.list);
  const needsConnections = $derived(list.some((t) => t.destination?.type && t.destination.type !== 'none'));
  let sender = $state.raw<{owner:string;verified:boolean} | null>(null);
  let connected = $state.raw<Set<string> | null>(null);
  $effect(() => {
    const id = ws.currentId;
    connected = null;
    sender = null;
    if (!id || !needsConnections) return;
    const owner = auth.me?.id;
    let stale = false;
    if (owner) void api.get<EmailSenderResp>('/email-sender').then((result) => {
      if (!stale) sender = { owner, verified: result.verified === true };
    }).catch(() => { /* A missing reading leaves sender status unknown. */ });
    void api.get<Integration[]>(`/workspaces/${encodeURIComponent(id)}/integrations`).then((items) => {
      if (!stale) connected = new Set(items.filter((i) => i.enabled && i.has_bot_token).map((i) => i.channel));
    }).catch(() => { /* An unavailable readiness check is not proof of disconnection. */ });
    return () => { stale = true; };
  });
  const linkedMissing = $derived(
    !!expandedId && !creating && !editId && listSettledWs === ws.currentId && !scheduledTasks.loadingList && !scheduledTasks.listError && !list.some((t) => t.id === expandedId),
  );

  // ⌘K: create, plus Run / Pause / Edit for the expanded task (or the only one)
  // while the form is closed. One register() owns the set, so closing the
  // form or losing the task drops the row verbs.
  $effect(() => {
    if (!isPageActive()) return;
    const commands: Command[] = [];
    if (ws.currentId && canEdit) {
      commands.push({
        id: 'scheduled-tasks.new',
        title: 'New scheduled task…',
        group: 'Scheduled Tasks',
        keywords: 'create cron cadence report',
        run: () => { if (!creating && !editId) startCreate(); },
      });
    }
    if (!(creating || editId)) {
      const task = expandedId
        ? (list.find((t) => t.id === expandedId) ?? null)
        : (list.length === 1 ? list[0] : null);
      if (task && canEdit) {
        commands.push(
          { id: 'scheduled-tasks.run', title: `Run ${task.name} once`, group: 'Scheduled Tasks', keywords: 'run now', run: () => void runNow(task) },
          { id: 'scheduled-tasks.toggle', title: task.enabled ? `Pause ${task.name}` : `Resume ${task.name}`, group: 'Scheduled Tasks', run: () => void toggle(task) },
          { id: 'scheduled-tasks.edit', title: `Edit ${task.name}…`, group: 'Scheduled Tasks', run: () => openForm(task) },
        );
      }
    }
    return registry.register('scheduled-tasks', commands);
  });

  function openForm(task?: ScheduledTask): void {
    if (!ws.currentId || (task && task.workspace_id !== ws.currentId)) return;
    formRequested = true;
    opening = {workspace:ws.currentId, task};
  }
  function startCreate(): void {
    openForm();
  }

  // The list only receives run events. Another window can edit the task
  // while the row or its confirmation is open, even without a run.
  async function taskCurrent(t: ScheduledTask): Promise<boolean> {
    if (ws.currentId !== t.workspace_id) return false;
    const latest = await scheduledTasksApi.get(t.id);
    if (ws.currentId !== t.workspace_id) return false;
    if (latest.name === t.name && taskDefinition(latest) === taskDefinition(t)) return true;
    void scheduledTasks.loadList(t.workspace_id);
    toasts.error('This task changed elsewhere', 'Review its current settings and try again.');
    return false;
  }

  const toggling = new Set<string>();
  const removingIds = new Set<string>();
  const stoppingRunIds = new Set<string>();
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
  });
  async function toggle(t: ScheduledTask): Promise<void> {
    if (toggling.has(t.id) || ws.currentId !== t.workspace_id) return;
    toggling.add(t.id);
    try {
      if (!t.enabled) {
        const where = savedDestWhere(t.destination);
        if (where && !(await confirmOutward({
          verb: 'Resume and deliver', title: 'Resume scheduled delivery?', where,
          what: `The report of every run of “${t.name}” on its schedule, starting with the next run.`, who: destWho(t.destination),
        }))) return;
        if (!await taskCurrent(t)) return;
      }
      if (ws.currentId === t.workspace_id) await scheduledTasks.setEnabled(t.id, !t.enabled);
    } catch (e) {
      toastError(t.enabled ? `Couldn’t pause “${t.name}”` : `Couldn’t resume “${t.name}”`, e);
    } finally {
      toggling.delete(t.id);
    }
  }

  async function runNow(t: ScheduledTask): Promise<void> {
    // Outward-facing: a run with a delivery destination posts its report
    // right now — say where before it goes.
    const previous = expandedId;
    if (ws.currentId !== t.workspace_id || runningIds[t.id]) return;
    runningIds = { ...runningIds, [t.id]: true };
    try {
      if (!await confirmRunAndDeliver(t.name, t.destination) || !await taskCurrent(t) || ws.currentId !== t.workspace_id) return;
      await scheduledTasks.runNow(t.id);
      if (ws.currentId === t.workspace_id && previous === expandedId) expandedId = t.id;
    } catch (e) {
      toastError(`Couldn’t start “${t.name}”`, e);
    } finally {
      const { [t.id]: _done, ...rest } = runningIds;
      runningIds = rest;
    }
  }

  async function convertToWorkflow(t: ScheduledTask): Promise<void> {
    // The new workflow gets a schedule trigger on the SAME cadence. Keeping the
    // task running too doubles every run — and every delivery — so pausing it
    // is the default; keeping both is an explicit choice.
    if (converting || ws.currentId !== t.workspace_id) return;
    converting = true;
    try {
      let disableTask = false;
      if (t.enabled) {
        const { value } = await confirmer.choose(
          `“${t.name}” becomes a workflow with a schedule trigger on the same cadence. If the task keeps running too, it runs twice — and delivers twice.`,
          {
            title: 'Convert to workflow',
            options: [
              { label: 'Convert and pause the task', value: 'pause', kind: 'primary' },
              { label: 'Convert, keep both running', value: 'keep', kind: 'normal' },
            ],
          },
        );
        if (!value) return;
        disableTask = value === 'pause';
      }
      if (!await taskCurrent(t) || ws.currentId !== t.workspace_id) return;
      const res = await scheduledTasksApi.convertToWorkflow(t.id, disableTask);
      if (ws.currentId !== t.workspace_id) return;
      convertedWfId = res.workflow_id;
      if (disableTask && ws.currentId) void scheduledTasks.loadList(ws.currentId);
      // A missing trigger_id means the workflow has no schedule: say so
      // instead of claiming the conversion (and the pause) succeeded.
      const out = convertOutcome(res, t.name, disableTask);
      if (out.ok) toasts.success(out.title, out.body);
      else toasts.error(out.title, out.body);
    } catch (e) {
      toastError(`Couldn’t convert “${t.name}” to a workflow`, e);
    } finally {
      converting = false;
    }
  }

  async function remove(t: ScheduledTask): Promise<void> {
    if (
      ws.currentId !== t.workspace_id ||
      (typeof removingIds !== 'undefined' && removingIds.has(t.id)) ||
      (typeof destroyed === 'boolean' && destroyed)
    ) return;
    const ok = await confirmer.ask(`Delete “${t.name}”? It stops running and can’t be restored.`, {
      title: 'Delete scheduled task',
      confirmLabel: 'Delete',
      danger: true,
    });
    if (
      !ok ||
      ws.currentId !== t.workspace_id ||
      (typeof removingIds !== 'undefined' && removingIds.has(t.id)) ||
      (typeof destroyed === 'boolean' && destroyed)
    ) return;
    if (typeof removingIds !== 'undefined') removingIds.add(t.id);
    try {
      await scheduledTasks.remove(t.id);
      if ((typeof destroyed === 'boolean' && destroyed) || ws.currentId !== t.workspace_id) return;
      if (expandedId === t.id) expandedId = null;
      void focusAppContent(); // the row and its ⋯ trigger are gone
      toasts.success('Scheduled task deleted', t.name);
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError(`Couldn’t delete “${t.name}”`, e);
    } finally {
      if (typeof removingIds !== 'undefined') removingIds.delete(t.id);
    }
  }

  async function oneRunLocal(t: ScheduledTask): Promise<void> {
    if (runningIds[t.id] || ws.currentId !== t.workspace_id) return;
    const previous = expandedId;
    runningIds = { ...runningIds, [t.id]: true };
    try {
      const ok = await confirmer.ask(`Run “${t.name}” once with report delivery off? The task itself runs as configured. Future runs keep their destinations.`,
        { title: 'Store this report in Otto', confirmLabel: 'Run once' });
      if (!ok || !await taskCurrent(t) || ws.currentId !== t.workspace_id) return;
      await scheduledTasksApi.runLocal(t.id);
      if (ws.currentId !== t.workspace_id) return;
      if (expandedId === previous) expandedId = t.id;
      await scheduledTasks.loadRuns(t.id);
    } catch (e) {
      toastError('Couldn’t start this run', e);
    } finally {
      const { [t.id]: _done, ...rest } = runningIds;
      runningIds = rest;
    }
  }

  async function stewardship(t: ScheduledTask, action: 'accept' | 'offer' | 'cancel'): Promise<void> {
    const username = action === 'offer' ? (await confirmer.promptText('Enter the username of another editor in this workspace.', {title:'Offer ownership',confirmLabel:'Review transfer'}))?.trim() : undefined;
    if (action === 'offer' && !username) return;
    const message = action === 'offer'
      ? `Pause “${t.name}” and offer it to ${username}? They must accept before ownership changes. Acceptance removes the previous delivery settings. Editing or resuming cancels the offer.`
      : action === 'cancel' ? 'Withdraw this offer and keep the task paused?'
      : `The task stays paused and removes its delivery settings. Review the instructions before accepting. Future runs will use your identity.\n\n${t.provider} · ${t.cwd || 'Task folder'}\n${t.workflow_id ?? t.prompt}`;
    if (!await confirmer.ask(message, { title: t.name, confirmLabel: action === 'offer' ? 'Pause and offer' : action === 'accept' ? 'Accept ownership' : 'Withdraw offer' }) || ws.currentId !== t.workspace_id) return;
    try {
      const saved = await scheduledTasksApi.stewardship(t, action, username);
      if (ws.currentId !== t.workspace_id) return;
      await scheduledTasks.loadList(t.workspace_id);
      if (action === 'accept' && ws.currentId === t.workspace_id) openForm(saved);
    } catch (e) { toastError('Couldn’t update ownership',e); }
  }

  function rowMenu(e: MouseEvent, t: ScheduledTask): void {
    const items: MenuItem[] = [
      { label: 'Edit…', icon: 'edit', action: () => openForm(t) },
    ];
    if (t.destination?.type && t.destination.type !== 'none') items.push({label:'Run without report delivery…',action:()=>void oneRunLocal(t)});
    if (auth.me?.id && t.pending_owner_id === auth.me.id) {
      items.push({label:'Review transfer…',action:()=>void stewardship(t,'accept')});
    } else if (auth.me?.id && t.created_by === auth.me.id) {
      items.push(t.pending_owner_id ? {label:'Withdraw ownership offer…',action:()=>void stewardship(t,'cancel')} : {label:'Transfer ownership…',action:()=>void stewardship(t,'offer')});
    }
    // Resume is the leading button while paused, so it is not repeated here.
    if (t.enabled) items.push({ label: 'Pause', icon: 'pause', action: () => void toggle(t) });
    items.push(
      { label: 'Convert to workflow', icon: 'split', disabled: converting, action: () => void convertToWorkflow(t) },
      { separator: true },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void remove(t) },
    );
    ctxMenu.show(e, items);
  }

  async function toggleRuns(t: ScheduledTask): Promise<void> {
    if (expandedId === t.id) {
      expandedId = null;
      return;
    }
    expandedId = t.id;
    await scheduledTasks.loadRuns(t.id);
  }

  /** Stop a running run — asks first: the agent's work so far is not reported. */
  async function stopRun(r: ScheduledTaskRun, t: ScheduledTask): Promise<void> {
    if (
      ws.currentId !== t.workspace_id ||
      (typeof stoppingRunIds !== 'undefined' && stoppingRunIds.has(r.id)) ||
      (typeof destroyed === 'boolean' && destroyed)
    ) return;
    const ok = await confirmer.ask(
      `Stop this run of “${t.name}”? Its agent session (or shell command / workflow run) is stopped and nothing is delivered. The next scheduled run is unaffected.`,
      { title: 'Stop run', confirmLabel: 'Stop run', cancelLabel: 'Keep running', danger: true },
    );
    if (
      !ok ||
      ws.currentId !== t.workspace_id ||
      (typeof stoppingRunIds !== 'undefined' && stoppingRunIds.has(r.id)) ||
      (typeof destroyed === 'boolean' && destroyed)
    ) return;
    if (typeof stoppingRunIds !== 'undefined') stoppingRunIds.add(r.id);
    try {
      await scheduledTasksApi.cancelRun(r.id);
      if (!(typeof destroyed === 'boolean' && destroyed)) toasts.info('Stopping the run…', t.name);
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t stop the run', e);
    } finally {
      if (typeof stoppingRunIds !== 'undefined') stoppingRunIds.delete(r.id);
    }
    if (!(typeof destroyed === 'boolean' && destroyed) && ws.currentId === t.workspace_id) void scheduledTasks.loadRuns(t.id);
  }

  /** "Workflow run" opens THAT run — not the task's current workflow (which
   *  may have been re-pointed since). The run names its own workflow. */
  let runOpenSeq = 0;
  async function openWorkflowRun(runId: string): Promise<void> {
    const workspace = ws.currentId, seq = ++runOpenSeq;
    const current = () => ws.currentId === workspace && seq === runOpenSeq;
    let workflowId: string | undefined;
    try {
      // The summary projection (no node bodies / checkpoints): only the run's
      // workflow id is needed — the task may have been re-targeted since —
      // and `page.openRun` fetches the full run itself (S17-309).
      const p = await api.get<{ run?: { workflow_id?: string } | null }>(
        `/workflow-runs/${encodeURIComponent(runId)}/progress`,
      );
      workflowId = p.run?.workflow_id;
    } catch (e) {
      if (current()) toastError('Couldn’t open the workflow run', e);
      return;
    }
    if (!current()) return;
    if (!workflowId) {
      toasts.error('Couldn’t open the workflow run', 'This run did not name a workflow.');
      return;
    }
    if (!(await router.goChecked(`workflows/${encodeURIComponent(workflowId)}`))) return;
    try {
      const { workflowsPagePort } = await import('../../lib/uiCommands/workflows');
      const page = await workflowsPagePort.get(new AbortController().signal);
      if (current() && await page.open(workflowId) && current()) await page.openRun(workflowId, runId);
    } catch (e) {
      toastError('Couldn’t open the workflow run', e);
    }
  }

  /** A run row keeps View report inline; the rest go in its ⋯ menu. */
  function runMenu(e: MouseEvent, r: ScheduledTaskRun, t: ScheduledTask): void {
    const items: MenuItem[] = [];
    if (r.session_id) items.push({ label: 'Open session', icon: 'terminal', action: () => ws.navigateToSession(r.session_id!) });
    if (r.workflow_run_id) items.push({ label: 'Open workflow run', icon: 'split', action: () => void openWorkflowRun(r.workflow_run_id!) });
    if (r.status === 'running' && canEdit) items.push({ label: 'Stop run…', icon: 'stop', danger: true, action: () => void stopRun(r, t) });
    ctxMenu.show(e, items);
  }

  function loadedRuns(taskId: string): ScheduledTaskRun[] {
    return scheduledTasks.runsByTask[taskId] ?? [];
  }

  function runIsLive(status: string): boolean {
    return status === 'running' || status === 'pending';
  }

  /** In-flight Run now, or a loaded run that has not finished. */
  let wasStale = false; // rows show "Reconnecting…" inline (silent): say it once, at the edge
  $effect(() => { const stale = events.state !== 'connected' && list.some(taskRunLive); if (stale && !wasStale) announce('Reconnecting — live run status may be stale.'); wasStale = stale; });
  function taskRunLive(t: ScheduledTask): boolean {
    if (runningIds[t.id] || runIsLive(t.last_status ?? '')) return true;
    return loadedRuns(t.id).some((r) => runIsLive(r.status));
  }

  /** Newest by `started_at` (the runs API is newest-first; don't trust that here). */
  function newestLoadedRun(t: ScheduledTask): ScheduledTaskRun | null {
    let newest: ScheduledTaskRun | null = null;
    for (const r of loadedRuns(t.id)) {
      if (!newest || (r.started_at ?? '') > (newest.started_at ?? '')) newest = r;
    }
    return newest;
  }

  async function refreshTasks(): Promise<void> {
    const id = ws.currentId;
    if (!id) return;
    await scheduledTasks.loadList(id);
    const open = expandedId;
    if (open && ws.currentId === id && list.some(t => t.id === open)) await scheduledTasks.loadRuns(open);
  }
</script>

<div class="sched-page">
<ScheduledTasksHeader
  title={creating || editId ? (editId ? `Edit “${list.find((t) => t.id === editId)?.name ?? 'task'}”` : 'New scheduled task') : 'Scheduled Tasks'}
  formOpen={!!(creating || editId)} {formBusy} {canEdit} tasks={list} {automateView}
  onclose={() => void taskForm?.closeForm()} oncreate={startCreate} onrefresh={() => void refreshTasks()}
>
  {#snippet tools(formOpen)}
    <AutomateGuideButton current="scheduled-tasks" />
    {#if !formOpen}<CustomizeViewButton {...automateView} />{/if}
  {/snippet}
</ScheduledTasksHeader>
<PageBody width="readable">
<div class="sched">
  {#snippet addWorkspace(page: boolean)}
    <EmptyState
      variant={page ? 'page' : 'panel'}
      icon="calendar"
      title="Add a workspace"
      body="Scheduled tasks belong to a workspace. Add your project folder, then create a task."
      actionLabel="Add workspace"
      actionIcon="plus"
      onaction={() => (ui.newWorkspaceOpen = true)}
    />
  {/snippet}
  {#if (creating || editId) && !ws.currentId}
    {@render addWorkspace(false)}
  {/if}
  {#if formRequested}
    {#if TaskFormLazy.component}
      <TaskFormLazy.component bind:this={taskForm} bind:creating bind:editId bind:busy={formBusy} />
    {:else}
      <LoadState what="task form" variant="compact" loading={!TaskFormLazy.error} error={TaskFormLazy.error} empty onretry={() => TaskFormLazy.retry()} />
    {/if}
  {/if}
  {#if !(creating || editId)}
    {#if !ws.currentId}
      {@render addWorkspace(true)}
    {:else}
      {#if convertedWfId}
        {@const workflowId = convertedWfId}
        <Notice
          title="Created a workflow from this task."
          action={{ label: 'Open workflow', onclick: () => { convertedWfId = null; router.go(`workflows/${workflowId}`); } }}
          ondismiss={() => (convertedWfId = null)}
          dismissLabel="Dismiss workflow notice"
        />
      {/if}

      {#if linkedMissing}
        <EmptyState variant="panel" icon="calendar" title="Scheduled task not found" body="The linked task may have been deleted, or it belongs to another workspace." actionLabel="Show all tasks" onaction={() => { expandedId = null; router.replace('scheduled-tasks'); }} />
      {/if}

      <LazyMount lazy={FiresNextRadarLazy} what="upcoming tasks" variant="compact" props={{ wsId: ws.currentId, tasks: list, onopentask: expandLinked }} />
      <LoadState what="scheduled tasks" variant="page" loading={scheduledTasks.loadingList} error={scheduledTasks.listError} empty={list.length === 0} onretry={() => ws.currentId && void scheduledTasks.loadList(ws.currentId)}>
        {#snippet emptyView()}
          <EmptyState variant="page" icon="calendar" title="No scheduled tasks yet" body="Choose when to run a prompt and where to send the report." actionLabel={canEdit ? 'New task' : undefined} actionIcon="plus" onaction={startCreate}>
            <AutomateGuide current="scheduled-tasks" open />
          </EmptyState>
        {/snippet}
        <ul class="tasks">
          {#each list as t (t.id)}
            {@const live = taskRunLive(t)}
            {@const newest = newestLoadedRun(t)}
            {@const keepJobs = t.kind === 'agent_prompt' && t.provider === 'shell' && t.keep_background_jobs}
            <li class="task" class:expanded={expandedId === t.id} data-task-id={t.id}>
              <div class="task-main">
                <div class="task-info">
                  <div class="task-title">
                    <strong class="name" title={t.name}>{t.name}</strong>
                    {#if t.pending_owner_id}<Badge label={auth.me?.id === t.pending_owner_id ? 'Ownership offered to you' : 'Transfer pending'} />{/if}
                    {#if !t.enabled}<StatusBadge tone="neutral" label="Paused" />{/if}
                    {#if live}
                      <StatusBadge status={runStatus('running')} />
                    {:else}
                      {#if t.last_status}<StatusBadge status={runStatus(t.last_status)} />{/if}
                      {#if newest?.delivery_error}<StatusBadge tone="warning" label="Not delivered" title={newest.delivery_error} />{/if}
                    {/if}
                  </div>
                  <div class="meta">
                    <span title={(t.schedule?.cadence as string) === 'cron' ? `cron ${t.schedule?.expr as string}` : undefined}>{cadenceLabel(t.schedule, t.timezone, { cronWords: true })}</span>
                    <span aria-hidden="true">·</span>

                    {#if disconnected(t, connected, sender).length}<Badge tone="warn" label={`Disconnected · ${disconnected(t, connected, sender).join(', ')}`} />{/if}
                    {#if t.schedule.output_path && competitors(list, String(t.schedule.output_path), t.cwd, t.id).length}
                      <Badge tone="warn" label="Shared output" title={String(t.schedule.output_path)} />
                    {/if}
                    <span class="dest" title={destTitle(t)}>{destLabel(t)}</span>
                    {#if keepJobs}<span aria-hidden="true">·</span><span>Background jobs may continue after success</span>{/if}
                    {#if t.enabled && t.next_run_at}<span aria-hidden="true">·</span><span>Next <RelTime iso={t.next_run_at} /></span>{/if}
                  </div>
                </div>
                <div class="task-actions">
                  {#if canEdit}{#if !t.enabled}<button class="btn small" onclick={() => void toggle(t)} title="Resume this schedule"><Icon name="play" size={12} /> Resume</button>{/if}
                  <button class="btn small" onclick={() => runNow(t)} disabled={live} title={destLabel(t) === 'Report kept in Otto' ? 'Run once now' : `Run once now — ${destLabel(t).toLowerCase()}`}>
                    <Icon name="play" size={12} /> {runningIds[t.id] ? 'Starting…' : live ? 'Running…' : t.enabled ? 'Run now' : 'Run once'}
                  </button>{/if}
                  <button class="btn small ghost" onclick={() => toggleRuns(t)} aria-expanded={expandedId === t.id} aria-controls="runs-{t.id}">
                    <Icon name={expandedId === t.id ? 'chevronUp' : 'chevronDown'} size={12} /> Runs
                  </button>
                  {#if canEdit}<button class="icon-btn" onclick={(e) => rowMenu(e, t)} aria-label="More actions for {t.name}" title="More actions" aria-haspopup="menu"><Icon name="more" size={14} /></button>{/if}
                </div>
              </div>
              {#if live && events.state !== 'connected'}<p class="reconnect">Reconnecting — this run’s status may be stale.</p>{/if}
              {#if expandedId === t.id}
                <div class="runs" id="runs-{t.id}">
                  {#if newest?.trigger === 'manual'}
                    <p class="run-policy">{!t.enabled ? 'The schedule stays paused.' : t.next_run_at ? `Next scheduled run · ${fireLabel(t.next_run_at, t.timezone)}. A manual run keeps this schedule.` : 'No upcoming scheduled run.'}</p>
                  {/if}
                  {#if keepJobs}
                    <p class="run-policy">Status covers the foreground command only. Check each background job’s own logs for its result.</p>
                  {/if}
                  <LoadState what="runs" variant="compact" loading={!scheduledTasks.runsByTask[t.id] && !scheduledTasks.runsError[t.id]} error={scheduledTasks.runsError[t.id]} empty={(scheduledTasks.runsByTask[t.id] ?? []).length === 0} onretry={() => void scheduledTasks.loadRuns(t.id)}>
                    {#snippet emptyView()}
                      <EmptyState variant="panel" icon="clock" title="No runs yet" body={canEdit ? 'Use the task’s run button to start one.' : undefined} />
                    {/snippet}
                  {#each scheduledTasks.runsByTask[t.id] ?? [] as r (r.id)}
                    <div class="run">
                      <StatusBadge status={runStatus(r.status)} />
                      {#if r.occurrence_at}<span class="run-when">Due <RelTime iso={r.occurrence_at} /></span>{/if}
                      <span class="run-when"><RelTime iso={r.started_at} /></span>
                      <span class="run-sum" class:none={!r.summary} title={r.summary || undefined}>{runSummary(r)}</span>
                      {#if (r.attempts ?? 1) > 1}<Badge tone="warn" label={plural(r.attempts ?? 1, 'attempt')} />{/if}
                      {#if r.delivered}<Badge tone="ok" label="Delivered" />{/if}
                      {#if r.skipped_delivery}<Badge label="No change" title="Not delivered: the report is unchanged since the last run" />{/if}
                      {#if r.report_rel}<button class="btn small" onclick={() => (report = { taskId: t.id, runId: r.id, taskName: t.name })}>View report</button>{/if}
                      {#if r.session_id || r.workflow_run_id || (r.status === 'running' && canEdit)}<button class="icon-btn" onclick={(e) => runMenu(e, r, t)} aria-label="More actions for this run" title="More actions" aria-haspopup="menu"><Icon name="more" size={14} /></button>{/if}
                      {#if r.status === 'error' && r.error}<p class="run-err" role="note"><Icon name="warning" size={12} /> {runReason(r.error)}</p>
                      {:else if (r.status === 'skipped' || r.status === 'canceled') && r.error}<p class="run-err note" role="note">{runReason(r.error)}</p>{/if}
                      {#if r.delivery_error}<p class="run-err warn" role="note">Delivery issue · {r.delivery_error}</p>{/if}
                    </div>
                  {/each}
                  </LoadState>
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      </LoadState>
    {/if}
  {/if}

  {#if report}
    {#key report.runId}
      <LazyMount lazy={TaskReportModal} what="the task report" variant="compact"
        props={{ taskId: report.taskId, runId: report.runId, taskName: report.taskName, onclose: () => (report = null) }} />
    {/key}
  {/if}
</div>
</PageBody>
</div>

<style>
  /* Colors come from the app theme tokens (tokens.css) so the page adapts to
     light + dark. Buttons reuse the global `.btn`/`.btn.small/.primary/.danger`,
     fields the global `.input` / `.checkbox-row`. */
  @media (max-width: 640px) {
    .sched :global(.empty.page) { padding-block: var(--sp-3); }
    .sched-page :global(.page-header-bar .otab),
    .sched :global(.empty.page .btn), .task-actions button, .run button { min-block-size: 44px; }
    .task-actions button, .run button { min-inline-size: 44px; }
  }
  .sched-page { display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; font-variant-numeric: tabular-nums; }
  .sched-page :global(.page-header-bar) { --ph-h: 46px; background: var(--surface); }
  .sched-page :global(.ph-title) { font-size: var(--fs-xl); font-weight: 600; }
  .sched-page :global(.otab.on) { background: var(--accent-soft); color: var(--accent-text); border-block-end-color: transparent; border-radius: var(--radius-s); }
  .tasks { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; border-block-start: 1px solid var(--separator); }
  .task { border-block-end: 1px solid var(--separator); padding-block: 10px; padding-inline: 12px; color: var(--text); text-align: start; }
  .task.expanded { background: var(--accent-soft); }
  .task.expanded .name, .task-actions button[aria-expanded='true'] { color: var(--accent-text); }
  .task-main { display: flex; justify-content: space-between; align-items: center; gap: 12px; }
  .task-info { display: flex; flex-direction: column; gap: 2px; min-width: 0; flex: 1; }
  .task-title { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .name { font-size: var(--fs-m); font-weight: 600; color: var(--text); min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .meta { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; color: var(--text-dim); font-size: var(--fs-s); min-width: 0; }
  .dest { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 36ch; }
  .task-actions { display: flex; align-items: center; gap: 4px; flex-shrink: 0; }
  .runs { margin-block-start: 10px; border: 1px solid var(--separator); background: var(--surface); padding-inline: var(--sp-4); }
  .run-policy { margin: 0; padding-block: var(--sp-2); font-size: var(--fs-s); color: var(--text-dim); }
  .run { display: flex; align-items: center; gap: 8px; font-size: var(--fs-s); flex-wrap: wrap; color: var(--text); min-height: 30px; padding-block: var(--sp-2); }
  .run + .run { border-block-start: 1px solid var(--separator); }
  .run-when { color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .run-sum { flex: 1; min-width: 12ch; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .run-sum.none { color: var(--text-dim); font-style: italic; }
  .run-err { flex-basis: 100%; margin: 0; padding-inline-start: 4px; font-size: var(--fs-xs); color: var(--danger); overflow-wrap: anywhere; display: flex; gap: 4px; align-items: baseline; }
  .run-err.warn { color: var(--warning); }
  .run-err.note { color: var(--text-dim); }
  .reconnect { margin: 8px 0 0; font-size: var(--fs-s); color: var(--warning); }
  @media (max-width: 640px) {
    .task-main { flex-direction: column; align-items: stretch; gap: 8px; }
    .task-actions { flex-wrap: wrap; }
    .meta { gap: 2px 10px; }
    .meta > [aria-hidden='true'] { display: none; }
    .dest { max-width: 100%; }
  }
</style>
