<script lang="ts">
  import { formatDate } from '../../lib/intlCache';
  // Workflows (ux.md §1): one route switch. `#/workflows` uses the saved
  // landing tab, `#/workflows/runs` opens Runs, `#/workflows/all` the definitions,
  // `#/workflows/<wf>` the editor, `#/workflows/<wf>/optimize` the Optimize
  // review and `#/workflows/<wf>/runs/<run>[/<node>[/<child>]]` the run page
  // — the address notices and "Copy link" have always handed out. The editor,
  // Optimize, the start form and New workflow are lazy chunks. The page owns
  // the Runs · Workflows header, the start form (Run…, Run again…), the list
  // the screens share, ⌘K and the agent UI port.
  import { onDestroy, untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import { customizeViewItems } from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs, type ViewCustomization } from '../../lib/stores/pagePrefs.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { liveQuery, onLive, type LiveEvent } from '../../lib/live';
  import { ui } from '../../lib/stores/ui.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import AutomateGuide from '../../lib/components/LazyAutomateGuide.svelte';
  import AutomateGuideSheet from '../../lib/automate/AutomateGuideSheet.svelte';
  import { api } from '../../lib/api/client';
  import { intended, reportAction } from '../../lib/receipts/send';
  import type { RunWorkflowReq, Workflow, WorkflowRun, WorkflowValidationIssue } from '../../lib/api/types';
  import { copyWithToast } from '../../lib/clipboard';
  import { registry } from '../../lib/commands.svelte';
  import { useOwnRouteParts, usePageActive } from '../../lib/pageActive.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { router } from '../../lib/router.svelte';
  import { events } from '../../lib/events.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { workflowRuns } from '../../lib/stores/workflowRuns.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { onTabKey } from '../../lib/tabKeys';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { workflowsPagePort } from '../../lib/uiCommands/workflows';
  import GoalHost from './goal/GoalHost.svelte';
  import { openGoal } from './goal/goalLauncher.svelte';
  import { EditorLazy, NewWorkflowLazy, OlderLoopsLazy, OptimizeLazy, RunPageLazy, StartRunLazy, WorkflowListLazy } from './lazyViews';
  import type { LibraryPosition } from './list/workflowRows';
  import { RunCues } from './list/runCues';
  import type { RunQueuePosition, RunStatusFilter } from './runs/inboxFilter';
  import RunsInbox from './runs/RunsInbox.svelte';
  import { stopRun } from './runs/runActions';
  import { clockTime, fromActive, inboxFold, runTitle, type InboxRun } from './runs/runWords';
  import { parseWorkflowsRoute, runDeepLink, runRoutePath } from './runRoute';
  import { workflowsUi } from './workflowsUiState.svelte';

  const customization = {
    pageId: 'workflows',
    actions: [{ id: 'new', label: 'New workflow' }, { id: 'templates', label: 'Templates' }, { id: 'refresh', label: 'Refresh' }],
    defaultActions: ['new'],
    views: [{ id: 'workflows', label: 'Workflows' }, { id: 'runs', label: 'Runs' }],
    fallbackView: 'runs',
  } satisfies ViewCustomization;
  const isPageActive = usePageActive();
  const wfParts = useOwnRouteParts('workflows', () => router.parts, isPageActive);
  const pinned = $derived(pagePrefs.pinnedActions(customization.pageId, customization.defaultActions));
  const route = $derived(parseWorkflowsRoute(wfParts() as string[], untrack(() => pagePrefs.defaultView(customization.pageId, customization.fallbackView, customization.views))));
  const routeWorkflowId = $derived(route.view === 'runs' || route.view === 'list' ? null : route.workflowId);

  // The workspace's workflows: the Workflows tab, the inbox's filter, the
  // start form's picker and the agent port read the same list.
  let workflows = $state.raw<Workflow[]>([]);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let runsRefreshTick = $state(0);
  // Filters belong to the Runs tab, even when the workflow list temporarily replaces it.
  let library = $state.raw<LibraryPosition | null>(null);
  let runsQuery = $state('');
  let runsStatus = $state<RunStatusFilter>('all');
  let filtersWorkspace = untrack(() => ws.currentId);
  $effect.pre(() => {
    if (filtersWorkspace === ws.currentId) return;
    filtersWorkspace = ws.currentId;
    library = null;
    starting = null;
    creating = null;
    runsQuery = '';
    runsStatus = 'all';
  });
  let returnTo = $state.raw<RunQueuePosition | null>(null);
  $effect(() => {
    const id = ws.currentId;
    const view = route.view;
    if (id !== returnTo?.workspaceId || (view !== 'runs' && view !== 'run')) returnTo = null;
    if (id && id !== workflowsUi.runsWorkspace) workflowsUi.setRunsFilter(id, null);
  });
  const WORKFLOWS_SWR_MS = 15_000;
  let loadSeq = 0;
  let loadAc: AbortController | null = null;
  let loadedWs = '';
  let loadedAt = 0;
  onDestroy(() => loadAc?.abort());
  /** `quiet`: a background refresh shows no loading state and, when it fails,
   *  keeps what is on screen (resolves false, so its poller backs off). */
  async function load(force = false, quiet = false): Promise<boolean | void> {
    const wsId = ws.currentId;
    if (!wsId) return;
    if (!force && loadedWs === wsId && error === null && Date.now() - loadedAt < WORKFLOWS_SWR_MS) return;
    loadAc?.abort();
    const ac = new AbortController();
    loadAc = ac;
    const seq = ++loadSeq;
    if (!quiet) loading = true;
    try {
      const rows = await api.get<Workflow[]>(`/workspaces/${encodeURIComponent(wsId)}/workflows`, ac.signal);
      if (seq !== loadSeq || ac.signal.aborted || ws.currentId !== wsId) return;
      workflows = rows;
      error = null;
      loadedWs = wsId;
      loadedAt = Date.now();
    } catch (e) {
      if (seq !== loadSeq || ac.signal.aborted || ws.currentId !== wsId) return;
      if (!quiet || loadedWs !== wsId) error = loadErrorText(e);
      return false;
    } finally {
      if (seq === loadSeq && !ac.signal.aborted) loading = false;
    }
  }
  // Per workspace, and again whenever a tab is shown (SWR-guarded for 15 s on warm returns).
  $effect(() => {
    if (!isPageActive()) return;
    const id = ws.currentId;
    const tab = route.view === 'runs' || route.view === 'list';
    if (route.view === 'editor' || route.view === 'run') loadedAt = 0;
    if (!id || !tab) return;
    untrack(() => {
      if (loadedWs !== id) {
        workflows = workflows.filter((w) => w.workspace_id === id);
        loadedAt = 0;
        error = null;
      }
      void load(false);
      // Skip redundant `/workflow-runs/active` refetches on tab switches when
      // live runs are already loaded for this workspace and the WS is connected.
      if (!workflowRuns.isLoadedFor(id) || events.state !== 'connected') {
        void ws.refreshActiveWorkflowRuns();
      }
    });
  });

  // Another client created, renamed or deleted a workflow (`resource_changed`):
  // re-read the list. The open workflow, deleted elsewhere, closes to the list.
  let goneNotice = $state(false);
  useResourceSync({
    kinds: ['workflow'],
    workspaceId: () => ws.currentId,
    refetch: () => (ws.currentId ? load(true, true) : undefined),
    openId: () => (route.view === 'editor' || route.view === 'optimize' ? route.workflowId : null),
    // Only a list read for this workspace can say the open workflow is gone.
    has: (id) => loadedWs !== ws.currentId || workflows.some((w) => w.id === id),
    onOpenDeleted: () => { goneNotice = true; router.go('workflows/all'); },
  });

  // Its Starts column names each workflow's triggers.
  useResourceSync({
    kinds: ['workflow_trigger'],
    workspaceId: () => ws.currentId,
    refetch: () => { if (route.view === 'list') return void load(true, true); loadedAt = 0; },
  });

  // The Workflows tab shows each workflow's running count and last result: read
  // the list again when a run starts, waits or ends anywhere. Off the tab the
  // list is only marked stale, and showing the tab reads it.
  const runCues = new RunCues();
  $effect(() => {
    const id = ws.currentId;
    if (!id) return;
    const match = (ev: LiveEvent): boolean => ev.workspace_id === id && runCues.changed(ev);
    if (!isPageActive() || route.view !== 'list') {
      return onLive(['workflow_run_updated'], (ev) => { if (match(ev)) loadedAt = 0; });
    }
    const poller = liveQuery({
      on: ['workflow_run_updated'], match, run: () => load(true, true),
      fallbackMs: 60_000, minIntervalMs: 3_000, immediate: false,
    });
    return () => poller.stop();
  });

  function refreshActiveView(tab: 'runs' | 'list'): void {
    if (tab === 'runs') {
      void ws.refreshActiveWorkflowRuns();
      runsRefreshTick++;
    }
    void load(true);
  }

  const needsCount = $derived(ws.activeWorkflowRuns.filter((r) => inboxFold(fromActive(r).state) === 'needs').length);

  /** The Workflows tab's count: what a person authored, goals apart. */
  const definitions = $derived(workflows.filter((w) => w.origin !== 'goal').length);

  // ── the start form (Run…, Run again…) and New workflow ─────────────────
  let starting = $state.raw<{ workflow: Workflow | null; prefill?: { input: unknown; from: string; originLabel?: string }; typicalMs?: number | null } | null>(null);
  let creating = $state<'new' | 'templates' | null>(null);

  let guideOpen = $state(false);
  function headerMenu(tab: 'runs' | 'list'): MenuItem[] {
    return [
      ...(ws.currentId && !viewport.navDrawer && !pinned.includes('new') ? [{ label: 'New workflow', icon: 'plus', action: () => { creating = 'new'; } }] : []),
      ...(ws.currentId && !viewport.navDrawer && !pinned.includes('templates') ? [{ label: 'Templates', icon: 'listBullet', action: () => { creating = 'templates'; } }] : []),
      ...(ws.currentId && !pinned.includes('refresh') ? [{ label: 'Refresh', icon: 'refresh', action: () => refreshActiveView(tab) }] : []),
      { label: 'Customize view', icon: 'sliders', children: customizeViewItems(customization) },
      { label: 'Which automation should I use?', icon: 'info', action: () => { guideOpen = true; } },
    ];
  }

  function startRun(wf: Workflow | null = null): void {
    if (wf?.workspace_id && wf.workspace_id !== ws.currentId) return;
    starting = { workflow: wf };
  }
  const dayTime = (iso: string): string => {
    const d = new Date(iso);
    const day = d.toDateString() === new Date().toDateString() ? 'today' : formatDate(d, { month: 'short', day: 'numeric' });
    return `${day}, ${clockTime(iso)}`;
  };
  async function runAgain(run: WorkflowRun): Promise<void> {
    try {
      const wf = workflows.find((w) => w.id === run.workflow_id) ?? (await api.get<Workflow>(`/workflows/${encodeURIComponent(run.workflow_id)}`));
      if (wf.workspace_id !== ws.currentId) return;
      const ov = run.overview ?? null;
      const subject = runTitle({ overview: ov, message: null, branch: null, repo: null, pr: null, workflowName: wf.name });
      starting = { workflow: wf, prefill: { input: run.input, from: `${subject} (${dayTime(run.started_at)})`, originLabel: ov?.origin?.channel_name ?? undefined }, typicalMs: ov?.typical_ms ?? null };
    } catch (e) {
      toastError('Couldn’t open the start form', e);
    }
  }
  function rememberLibrary(position: LibraryPosition): void {
    if (position.workspace !== ws.currentId) return;
    // A new or duplicated workflow may not match the old filter.
    if (route.view !== 'editor' || route.workflowId === position.focusId) library = position;
  }
  // A list GET begun before a write must not replace the committed change.
  function invalidateList(): void {
    loadSeq++;
    loadAc?.abort();
    loading = false;
    loadedAt = 0;
  }
  function workflowDeleted(id: string): void {
    if (workflows.some(w => w.id === id)) invalidateList();
    workflows = workflows.filter((w) => w.id !== id);
    if (routeWorkflowId === id) router.go('workflows/all');
  }
  function created(wf: Workflow): void {
    if (wf.workspace_id !== ws.currentId) return;
    creating = null;
    library = null;
    invalidateList();
    workflows = [wf, ...workflows.filter((w) => w.id !== wf.id)];
    router.go(`workflows/${wf.id}`);
  }
  // A visit to Runs needs no workflow mutations or schedule management.
  // A slow import must never carry an action across a workspace switch.
  async function actionsFor(id: string) {
    try {
      const actions = await import('./list/workflowActions');
      if (ws.currentId === id) return actions;
    } catch (e) {
      if (ws.currentId === id) toastError('Couldn’t load workflow actions', e);
    }
  }
  async function newBlank(): Promise<void> {
    const id = ws.currentId;
    if (!id) return;
    const wf = await (await actionsFor(id))?.createBlankWorkflow(id);
    if (wf) created(wf);
  }

  /** "Runs of this workflow": the Runs tab, filtered. */
  function runsOf(workflowId: string): void {
    runsQuery = '';
    runsStatus = 'all';
    workflowsUi.setRunsFilter(ws.currentId, workflowId);
    router.go('workflows/runs');
  }

  function runMenu(r: InboxRun): MenuItem[] {
    const items: MenuItem[] = [
      { label: 'Copy link', icon: 'link', action: () => void copyWithToast(runDeepLink(window.location, r.workflowId, r.id), 'Run link') },
      { label: 'Open workflow', icon: 'workbench', action: () => router.go(`workflows/${r.workflowId}`) },
      { label: 'Run again with these inputs…', icon: 'play', action: () => void api.get<WorkflowRun>(`/workflow-runs/${encodeURIComponent(r.id)}`).then(runAgain, (e) => toastError('Couldn’t read the run', e)) },
    ];
    if (inboxFold(r.state) !== 'recent') items.push({ separator: true }, { label: 'Stop run…', icon: 'stop', danger: true, action: () => void stopRun(r.id) });
    return items;
  }
  function workflowMenu(wf: Workflow): MenuItem[] {
    const wsId = ws.currentId ?? '';
    return [
      { label: 'Open', icon: 'external', action: () => router.go(`workflows/${wf.id}`) },
      { label: 'Run…', icon: 'play', action: () => startRun(wf) },
      { label: 'Runs of this workflow', icon: 'clock', action: () => runsOf(wf.id) },
      { label: 'Optimize…', icon: 'zap', action: () => router.go(`workflows/${wf.id}/optimize`) },
      { separator: true },
      { label: 'Rename…', icon: 'edit', action: async () => {
        const w = await (await actionsFor(wsId))?.renameWorkflow(wf);
        if (!w || ws.currentId !== wsId) return;
        invalidateList();
        workflows = workflows.map((x) => (x.id === w.id ? { ...x, name: w.name } : x));
      } },
      { label: 'Duplicate', icon: 'copy', action: async () => { const c = await (await actionsFor(wsId))?.duplicateWorkflow(wsId, wf); if (c) created(c); } },
      { separator: true },
      { label: 'Delete workflow…', icon: 'trash', danger: true, action: async () => { if (await (await actionsFor(wsId))?.deleteWorkflow(wf)) workflowDeleted(wf.id); } },
    ];
  }

  // ⌘K: the module's verbs (the run page and the editor add their own).
  $effect(() => {
    if (!isPageActive()) return;
    const open = routeWorkflowId;
    return registry.register('workflows', [
      { id: 'workflows.new', title: 'New workflow…', group: 'Workflows', keywords: 'create describe generate automation template', run: () => (creating = 'new') },
      { id: 'workflows.blank', title: 'New blank workflow', group: 'Workflows', keywords: 'create empty canvas', run: () => void newBlank() },
      { id: 'workflows.run', title: 'Run workflow…', group: 'Workflows', keywords: 'start execute input', run: () => startRun(workflows.find((w) => w.id === open) ?? null) },
      ...(open && route.view === 'editor'
        ? [{ id: 'workflows.optimize', title: 'Optimize workflow…', group: 'Workflows', keywords: 'faster parallel speed', run: () => router.go(`workflows/${open}/optimize`) }]
        : []),
    ]);
  });

  // Agent UI control (lib/uiCommands/workflows.ts): the agent opens workflows
  // and runs through the same routes a person's clicks use.
  $effect(() =>
    workflowsPagePort.bind({
      list: () => workflows,
      loading: () => loading,
      currentId: () => routeWorkflowId,
      open: (id: string) => router.goChecked(`workflows/${id}`),
      openRun: async (workflowId: string, runId: string) => void (await router.goChecked(runRoutePath(workflowId, runId))),
      async start(body: RunWorkflowReq): Promise<WorkflowRun | null> {
        const id = routeWorkflowId;
        if (!id) return null;
        const post = intended({ kind: 'workflow', workflow: id });
        try {
          const wf = await api.get<Workflow>(`/workflows/${encodeURIComponent(id)}`);
          const check = await api.post<{ valid: boolean; issues: WorkflowValidationIssue[] }>(`/workflows/${encodeURIComponent(id)}/validate`, { graph: wf.graph });
          if (!check.valid) {
            toasts.error('The workflow has problems', check.issues[0]?.message ?? 'Open the workflow to fix them.');
            return null;
          }
          const run = await post(() => api.post<WorkflowRun>(`/workflows/${encodeURIComponent(id)}/run`, body), () => id === routeWorkflowId);
          router.go(runRoutePath(id, run.id));
          return run;
        } catch (e) {
          reportAction(e, 'Couldn’t start the run');
          return null;
        }
      },
      currentRun: () => workflowsUi.shownRun,
    }),
  );
</script>

<div class="wf-root">
{#if route.view === 'runs' || route.view === 'list'}
  {@const tab = route.view}
  <PageHeader title="Workflows" class="wf-overview-header" tabsPlacement={viewport.isPhone ? 'below' : 'inline'} more={() => headerMenu(tab)}>
    {#snippet tabs()}
      <div class="segmented" role="tablist" tabindex="-1" aria-label="Workflows view" onkeydown={(e) => onTabKey(e, { activate: 'click' })}>
        <button type="button" class="runs-tab" role="tab" data-testid="wf-tab-runs" tabindex={tab === 'runs' ? 0 : -1} aria-selected={tab === 'runs'} class:active={tab === 'runs'} onclick={() => router.go('workflows/runs')}>
          Runs{#if needsCount}<Badge tone="warn" label={String(needsCount)} title="{needsCount} waiting on you" />{/if}
        </button>
        <button type="button" role="tab" data-testid="wf-tab-workflows" tabindex={tab === 'list' ? 0 : -1} aria-selected={tab === 'list'} class:active={tab === 'list'} onclick={() => router.go('workflows/all')}>Workflows{#if definitions}<span class="n">{definitions}</span>{/if}</button>
      </div>
    {/snippet}
    {#snippet actions()}
      {#if ws.currentId && pinned.includes('refresh')}
        <button type="button" class="icon-btn" aria-label="Refresh" title="Refresh" data-icon="refresh" onclick={() => refreshActiveView(tab)}><Icon name="refresh" size={14} /></button>
      {/if}
      {#if ws.currentId && !viewport.navDrawer && pinned.includes('templates')}
        <button type="button" class="btn small" data-icon="listBullet" onclick={() => (creating = 'templates')}>Templates</button>
      {/if}
      {#if ws.currentId && workflows.length && !viewport.navDrawer && pinned.includes('new')}
        <button type="button" class="btn small" data-icon="plus" onclick={() => (creating = 'new')}><Icon name="plus" size={12} /> New workflow</button>
      {/if}
      {#if workflows.length}
        <button type="button" class="btn small" data-keep data-testid="wf-header-run" onclick={() => startRun()}><Icon name="play" size={12} /> Run…</button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody padded={false}>
    {#if goneNotice}
      <Notice title="Workflow deleted" ondismiss={() => (goneNotice = false)} dismissLabel="Dismiss the deleted-workflow notice">The workflow you had open was deleted from another window or device, so it was closed.</Notice>
    {/if}
    {#if ws.currentId && !loading && !error && !workflows.length && !ws.activeWorkflowRuns.length}
      <!-- A first visit: which Automate tool fits, beside the empty state. -->
      <div class="read-col wf-guide"><AutomateGuide current="workflows" open /></div>
    {/if}
    {#if !ws.currentId}
      <EmptyState variant="page" icon="workbench" title="Add a workspace to get started"
        body="Workflows and their runs belong to a workspace." actionLabel="Add workspace" actionIcon="plus"
        onaction={() => (ui.newWorkspaceOpen = true)} />
    {:else if tab === 'runs' && error && !workflows.length}
      <!-- Without its workflows the inbox would claim "No workflows yet". -->
      <div class="read-col"><LoadState what="workflows" variant="page" empty {error} onretry={() => void load()} /></div>
    {:else if tab === 'runs'}
      {#key ws.currentId}
        <RunsInbox definitionsLoading={loading && !workflows.length} workspaceId={ws.currentId} active={ws.activeWorkflowRuns} workflows={workflows} refreshKey={runsRefreshTick}
          bind:query={runsQuery} bind:statusFilter={runsStatus}
          bind:workflowFilter={() => workflowsUi.runsWorkspace === ws.currentId ? workflowsUi.runsFilter : null, v => workflowsUi.setRunsFilter(ws.currentId, v)}
          restore={returnTo?.workspaceId === ws.currentId ? returnTo : null}
          onopen={(wf, run, position, node, child) => { returnTo = position; router.go(runRoutePath(wf, run, node, child)); }}
          onworkflow={(id) => router.go(`workflows/${id}`)} onagain={runAgain}
          menu={runMenu} onrun={() => startRun()} onnewworkflow={viewport.navDrawer ? undefined : () => (creating = 'new')} />
      {/key}
      <div class="read-col wf-older"><LazyMount lazy={OlderLoopsLazy} what="older goal loops" quiet props={{ workspaceId: ws.currentId }} /></div>
    {:else}
      {#key ws.currentId}
        <LazyMount lazy={WorkflowListLazy} what="workflows" props={{
          workflows, loading, error, workspace: ws.currentId, restore: library,
          onsuspend: rememberLibrary,
          onretry: () => void load(),
          onopen: (wf: Workflow) => router.go(`workflows/${wf.id}`),
          onlast: (wf: Workflow) => { if (wf.last_run) router.go(runRoutePath(wf.id, wf.last_run.id)); },
          onedit: (wf: Workflow) => router.go(`workflows/${wf.id}`),
          onrun: (wf: Workflow) => startRun(wf),
          menu: workflowMenu, onnew: viewport.navDrawer ? undefined : () => (creating = 'new')
        }} />
      {/key}
    {/if}
  </PageBody>
{:else if route.view === 'run'}
  {#key route.runId}
    {@const r = route}
    <LazyMount lazy={RunPageLazy} what="the run" props={{
      workspaceId: ws.currentId ?? '', workflowId: r.workflowId, workflowLabel: workflows.find((w) => w.id === r.workflowId)?.name,
      runId: r.runId, nodeId: r.nodeId ?? null, childId: r.childId ?? null,
      onselect: (n: string | null, c: string | null) => router.go(runRoutePath(r.workflowId, r.runId, n, c)),
      onback: () => router.go('workflows/runs'),
      // The editor opens on this run's step states (one click back: Open run).
      onopenworkflow: () => { workflowsUi.editorFromRun = { workflowId: r.workflowId, runId: r.runId }; router.go(`workflows/${r.workflowId}`); },
      onrunagain: (run: WorkflowRun) => void runAgain(run),
    }} />
  {/key}
{:else if route.view === 'optimize'}
  {#key route.workflowId}<LazyMount lazy={OptimizeLazy} what="Optimize" props={{ workflowId: route.workflowId }} />{/key}
{:else}
  {#key route.workflowId}
    <LazyMount lazy={EditorLazy} what="the workflow" props={{ workflowId: route.workflowId, onrunsof: runsOf, ondeleted: workflowDeleted }} />
  {/key}
{/if}
</div>

{#if starting}
  <LazyMount lazy={StartRunLazy} what="the start form" quiet onerror={() => (starting = null)}
    props={{ workflow: starting.workflow, workflows: workflows.filter((w) => w.origin !== 'goal'), prefill: starting.prefill ?? null, typicalMs: starting.typicalMs ?? null, onclose: () => (starting = null),
      ongoal: () => { starting = null; openGoal(); } }} />
{/if}
<!-- The Goal form: "A goal…", ⌘K "New goal…" and every staged hand-off (Insights, the Automate guide, an older loop's Continue). -->
{#if ws.currentId}<GoalHost workspaceId={ws.currentId} />{/if}
{#if guideOpen}<AutomateGuideSheet current="workflows" onclose={() => (guideOpen = false)} />{/if}
{#if creating && ws.currentId}
  <LazyMount lazy={NewWorkflowLazy} what="New workflow" quiet onerror={() => (creating = null)} props={{ workspaceId: ws.currentId, templatesOnly: creating === 'templates', oncreated: created, onclose: () => (creating = null) }} />
{/if}

<style>
  .wf-root {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
    font-variant-numeric: tabular-nums;
  }
  .wf-root :global(.page-header-bar) { background: var(--surface); }
  .n { margin-inline-start: var(--sp-2); font-weight: 400; color: var(--text-dim); }
  .wf-older {
    padding-block-end: var(--sp-6);
  }
  .wf-guide {
    padding-block-start: var(--sp-6);
  }
  /* The same count as beside Workflows in the sidebar. */
  .runs-tab :global(.badge) { border-color: transparent; background: var(--badge-needs-bg); color: var(--badge-needs-text); font-weight: 600; }
  .runs-tab { display: inline-flex; align-items: center; gap: var(--sp-2); font-variant-numeric: tabular-nums; }
  @media (pointer: coarse) {
    .wf-root .segmented { block-size: auto; }
    .segmented > button { min-block-size: var(--hit-min); }
    .segmented > button::after { content: none; }
  }
</style>
