<script lang="ts">
  // One run's page (ux.md §4, §5): the header (subject, the run's word, Copy
  // link, the runState's one primary, Stop never beside it), the run column (ring,
  // sentence, facts, the runState card, the steps in execution order) as the
  // page's list pane (ListDetail, wide preset) and the step pane beside it; on
  // a phone a step is pushed with "‹ Run" in the header. Mounted by the
  // route #/workflows/<wf>/runs/<run>[/<node>[/<child>]]: `nodeId`/`childId`
  // are the route's, `onselect` writes it. Live through RunSync.
  import { onMount, untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import StatusBadge from '../../../lib/components/StatusBadge.svelte';
  import { api, ApiError, baseUrl } from '../../../lib/api/client';
  import { events } from '../../../lib/events.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import { downloadBlob } from '../../../lib/downloadBlob';
  import { toastError } from '../../../lib/toastError';
  import { loadErrorText } from '../../../lib/loadError';
  import { loadIdeRuntimeSessionPort, type RuntimeSessionPort } from '../../../lib/runtimeThreadPort';
  import { now as clockNow, nowMinute } from '../../../lib/stores/now.svelte';
  import { elapsed } from '../../../lib/statusWords';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import type { NodeRunState, RuntimeSession, Workflow, WorkflowGraph, WorkflowRun, WorkflowVersion } from '../../../lib/api/types';
  import { runDeepLink } from '../runRoute';
  import { RunSync } from '../runSync.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { goalWorkPrompt, graphCriteria } from '../goal/goalCheck';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import BranchInspector from './BranchInspector.svelte';
  import { workflowCheckpointDetail, workflowCheckpointPage } from '../../../lib/api/workflows';
  import { checkoutRevisions, retryScope } from './runEvidence';
  import { graphSideEffects } from '../sideEffects';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { waitingForOwner } from '../approvalPolicy';
  import RunOverview from './RunOverview.svelte';
  import StepList from './StepList.svelte';
  import StepPane from './StepPane.svelte';
  import GoalSummary from '../../../lib/components/GoalSummary.svelte';
  import { cancelQueued, pauseRun, rereview, resumeRun, retryStep, steerRun, stopRun } from './runActions';
  import { fallbackState, runMetrics, runTitle, runWord, stepDuration } from './runWords';
  import { annotateRetriedChildren, defaultSelection, entrySteps, loopChildren, mergeStepChildren, orderSteps, RESULT, reuseMergedNode, settledNodes, stepNumber, type MergedNodeCacheEntry, type StepChild } from './stepOrder';
  import { markRunOpened } from './seenRuns';
  import { registry } from '../../../lib/commands.svelte';
  import { workflowsUi } from '../workflowsUiState.svelte';

  interface Props {
    workspaceId: string;
    workflowId: string;
    workflowLabel?: string;
    inbox?: boolean;
    runId: string;
    nodeId?: string | null;
    childId?: string | null;
    /** A step (or reviewer) was picked; null goes back to the run. */
    onselect: (nodeId: string | null, childId: string | null) => void;
    onback: () => void;
    onopenworkflow?: () => void;
    /** "Run again…": the start form, pre-filled from this run's input. */
    onrunagain?: (run: WorkflowRun) => void;
  }
  let { workspaceId, inbox = false, workflowLabel, runId, nodeId = null, childId = null, onselect, onback, onopenworkflow, onrunagain }: Props = $props();

  const sync = new RunSync(usePageActive());
  sync.track();

  let graph = $state.raw<WorkflowGraph>({ nodes: [], edges: [] });
  let workflowName = $state('');
  let fellBackToCurrentDef = $state(false);
  let defUnavailable = $state(false);
  let defError = $state<string | null>(null);
  let defRetrying = $state(false);
  let inspecting = $state<string | null>(null);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let missing = $state(false);
  let reload = $state(0);
  /** A card's ask for a tab ("Answer in the conversation"). */
  let askedTab = $state<string | null>(null);
  // Threads runtime store (through the port): keeps agent-opened sub-threads
  // live in the step list the moment they are created (before the step settles).
  let rtPort = $state.raw<RuntimeSessionPort | null>(null);
  onMount(() => {
    if (inbox) return;
    let active = true;
    let unmountRt: (() => void) | null = null;
    void loadIdeRuntimeSessionPort()
      .then((port) => {
        if (!active) return;
        rtPort = port;
        unmountRt = port.runtimeThreads.mount();
      })
      .catch(() => {});
    return () => {
      active = false;
      unmountRt?.();
    };
  });

  // The run's pinned version (one read), else today's definition.
  async function fetchDefinition(
    wfId: string,
    version: number | null | undefined,
    signal?: AbortSignal,
  ): Promise<{ g: Pick<Workflow, 'graph' | 'name'> | null; fellBack: boolean; err: string | null }> {
    let g: Pick<Workflow, 'graph' | 'name'> | null = null;
    let fellBack = false;
    let err: string | null = null;
    if (version) {
      try {
        g = await api.get<WorkflowVersion>(`/workflows/${encodeURIComponent(wfId)}/versions/${version}`, signal);
      } catch (e) {
        fellBack = true;
        err = loadErrorText(e);
        try {
          g = await api.get<Workflow>(`/workflows/${encodeURIComponent(wfId)}`, signal);
        } catch (e2) {
          err = loadErrorText(e2);
          g = null;
        }
      }
    } else {
      try {
        g = await api.get<Workflow>(`/workflows/${encodeURIComponent(wfId)}`, signal);
      } catch (e) {
        err = loadErrorText(e);
        g = null;
      }
    }
    return { g, fellBack, err };
  }

  async function retryDefinition(): Promise<void> {
    if (!run || defRetrying) return;
    const targetRunId = run.id;
    defRetrying = true;
    try {
      const res = await fetchDefinition(run.workflow_id, run.workflow_version);
      if (runId !== targetRunId) return;
      if (res.g) {
        graph = res.g.graph;
        workflowName = res.g.name;
        fellBackToCurrentDef = res.fellBack;
        defUnavailable = false;
        defError = null;
      } else {
        defUnavailable = true;
        defError = res.err ?? 'Step names, wiring, and criteria couldn’t be loaded.';
      }
    } finally {
      defRetrying = false;
    }
  }

  const currentRunId = $derived(runId);
  let loadSeq = 0;
  $effect(() => {
    const id = currentRunId;
    void reload;
    if (id && !inbox) markRunOpened(id);
    const seq = ++loadSeq;
    const ac = new AbortController();
    loading = true;
    error = null;
    missing = false;
    defUnavailable = false;
    defError = null;
    (async () => {
      try {
        // The definition read waits for the run: only the run names its pinned
        // version (prefetching today's graph wasted a read on every older run).
        const run = await api.get<WorkflowRun>(`/workflow-runs/${encodeURIComponent(id)}`, ac.signal);
        if (seq !== loadSeq || ac.signal.aborted || id !== currentRunId) return;
        const { g, fellBack, err } = await fetchDefinition(run.workflow_id, run.workflow_version, ac.signal);
        if (seq !== loadSeq || ac.signal.aborted || id !== currentRunId) return;
        graph = g?.graph ?? { nodes: [], edges: [] };
        workflowName = g?.name ?? '';
        fellBackToCurrentDef = fellBack && !!g;
        defUnavailable = !g;
        defError = !g ? (err ?? 'Step names, wiring, and criteria couldn’t be loaded.') : null;
        sync.run = run;
      } catch (e) {
        if (seq !== loadSeq || ac.signal.aborted) return;
        if (e instanceof ApiError && e.status === 404) missing = true;
        else error = loadErrorText(e);
      } finally {
        if (seq === loadSeq && !ac.signal.aborted) loading = false;
      }
    })();
    return () => ac.abort();
  });

  const run = $derived(sync.run?.id === runId ? sync.run : null);
  const checkpoints = $derived(sync.run?.id === runId ? sync.checkpoints : []);
  const live = $derived(run?.status === 'pending' || run?.status === 'running');
  const now = $derived(live ? clockNow() : nowMinute());
  const runState = $derived(run ? (run.overview?.state ?? fallbackState(run.status, run.waiting_approval)) : 'unknown');
  // The socket is reconnecting: what the page shows may be behind (ux.md §4.6).
  const word = $derived(
    !run ? { word: '', tone: '' as const }
    : live && events.state === 'connecting' ? { word: 'Reconnecting…', tone: '' as const }
    : runWord(run.overview ?? { state: runState, attention: [] }, { startedAt: run.started_at, now, raw: run.status }),
  );
  // When the page last heard of the run: the sub line says it while the socket is down.
  let heardAt = $state(Date.now());
  $effect(() => {
    void run?.rev;
    heardAt = Date.now();
  });
  const stale = $derived(!!run && live && events.state === 'connecting');
  // The agent UI port's "the run on screen" (lib/uiCommands/workflows.ts).
  $effect(() => {
    if (!inbox) workflowsUi.shownRun = run;
  });
  $effect(() => { if (!inbox) return () => (workflowsUi.shownRun = null); });
  // Watch each step's thread family and load its linked sub-threads so StepList
  // stays live across ticks, retries failed loads, and survives reconnects.
  const stepThreadKey = $derived(
    run
      ? [...new Set(
          run.nodes.flatMap((n) => [
            ...(n.thread?.runner === 'threads' && n.thread.available !== false && n.thread.thread_id ? [n.thread.thread_id] : []),
            ...(n.children ?? []).flatMap((c) => (c.thread_id ? [c.thread_id] : [])),
          ]),
        )].join(',')
      : '',
  );
  // Families already loaded on this page: a new sub-thread loads its own
  // family, not /peers again for every thread seen so far (a reconnect
  // refreshes watched families in the store).
  const loadedFamilies = new Set<string>();
  $effect(() => {
    const port = rtPort;
    const key = stepThreadKey;
    if (!port || !key) return;
    const ids = key.split(',').filter(Boolean);
    const releases = untrack(() => ids.map((tid) => port.runtimeThreads.watchGroup(tid)));
    let stopped = false;
    const timers: ReturnType<typeof setTimeout>[] = [];
    const loadFamily = (tid: string, attempt: number): void => {
      if (stopped) return;
      const ready = port.runtimeThreads.get(tid) ? Promise.resolve() : port.runtimeThreads.loadOne(tid).then(() => undefined);
      void ready
        .then(() => port.runtimeThreads.loadLinked(tid, attempt === 0 ? 2000 : 0))
        .then(() => void loadedFamilies.add(tid))
        .catch((e: unknown) => {
          const status = (e as { status?: unknown } | null)?.status;
          if (stopped || status === 403 || status === 404 || attempt >= 3) return;
          timers.push(setTimeout(() => loadFamily(tid, attempt + 1), 1500 * 2 ** attempt));
        });
    };
    untrack(() => {
      for (const tid of ids) if (!loadedFamilies.has(tid)) loadFamily(tid, 0);
    });
    return () => {
      stopped = true;
      for (const t of timers) clearTimeout(t);
      for (const off of releases) off();
    };
  });

  // A loop step's iterations are its child rows (from the run's checkpoints),
  // merged with every live/known agent-opened sub-thread in each step's group.
  // Keep previous node/array references when children are structurally unchanged
  // so streaming `last_active_at` updates don't churn the step pane.
  // Only the step families' rows (the store's per-parent index), and the same
  // array while none of them changed: another thread streaming anywhere in
  // the app no longer re-runs `nodes` below.
  let prevRt: RuntimeSession[] = [];
  const rtSessions = $derived.by(() => {
    const rt = rtPort?.runtimeThreads as (RuntimeSessionPort['runtimeThreads'] & { readonly childrenByParentId: Record<string, RuntimeSession[]> }) | undefined;
    const rows = new Set<RuntimeSession>();
    if (rt && stepThreadKey) {
      for (const id of stepThreadKey.split(',')) {
        const s = rt.get(id);
        if (s) rows.add(s);
        for (const c of rt.childrenByParentId[id] ?? []) rows.add(c);
      }
    }
    const next = [...rows];
    if (next.length === prevRt.length && next.every((s, i) => s === prevRt[i])) return prevRt;
    return (prevRt = next);
  });
  let prevMerged = new Map<string, MergedNodeCacheEntry>();
  let prevNodeList: NodeRunState[] = [];
  const nodes = $derived.by(() => {
    if (!run) {
      prevMerged = new Map();
      return (prevNodeList = []);
    }
    const next = new Map<string, MergedNodeCacheEntry>();
    const out = settledNodes(run.nodes, live).map((n) => {
      const baseChildren =
        !n.children?.length && checkpoints.some((c) => c.loop_id === n.node_id)
          ? loopChildren(checkpoints, n.node_id)
          : (n.children ?? []);
      const rootTid = n.thread?.runner === 'threads' ? n.thread.thread_id : null;
      const merged = rootTid || baseChildren.some((c) => c.thread_id)
        ? mergeStepChildren(baseChildren, rootTid, rtSessions)
        : (baseChildren as StepChild[]);
      const annotated = annotateRetriedChildren(merged, {
        loopId: n.node_id,
        checkpoints,
        nodeLogs: n.logs,
      });
      const entry = reuseMergedNode(n, annotated, prevMerged.get(n.node_id));
      next.set(n.node_id, entry);
      return entry.node;
    });
    prevMerged = next;
    if (prevNodeList.length === out.length && prevNodeList.every((x, i) => x === out[i])) return prevNodeList;
    return (prevNodeList = out);
  });
  // `orderSteps` does not depend on `now`, so 1s clock ticks don't rebuild
  // entries/openStep or churn StepPane's props while reading a live conversation.
  const entries = $derived(run ? orderSteps(nodes, graph) : []);
  const steps = $derived(entries.flatMap(entrySteps));
  const selected = $derived(nodeId ? { node: nodeId, child: childId } : defaultSelection(runState, entries, run?.overview?.failed_step?.node_id));
  const openStep = $derived(selected.node === RESULT ? null : (steps.find((s) => s.id === selected.node) ?? null));
  const navOrder = $derived<string[]>([
    ...(run?.status === 'success' || run?.status === 'canceled' ? [RESULT] : []),
    ...steps.map((s) => s.id),
  ]);
  const navIndex = $derived(navOrder.indexOf(selected.node));
  const hasPrevStep = $derived(navIndex > 0);
  const hasNextStep = $derived(navIndex >= 0 && navIndex < navOrder.length - 1);
  function goPrevStep(): void {
    if (navIndex > 0) select(navOrder[navIndex - 1], null);
  }
  function goNextStep(): void {
    if (navIndex >= 0 && navIndex < navOrder.length - 1) select(navOrder[navIndex + 1], null);
  }
  // Phone: a step (or the Result) is pushed over the run ("‹ Run").
  const pushed = $derived(viewport.navDrawer && !!nodeId);
  const nodeName = (id: string) => steps.find((s) => s.id === id)?.name ?? id;
  const criteria = $derived(graphCriteria(graph));
  const failedNode = $derived(run?.overview?.failed_step?.node_id ?? run?.nodes.find((n) => n.status === 'error')?.node_id ?? null);
  const workflowTitle = $derived(workflowName || workflowLabel || 'Workflow');
  const assignment = $derived(!fellBackToCurrentDef ? goalWorkPrompt(graph) : null);
  const title = $derived(run ? runTitle({ overview: run.overview ?? null, message: null, branch: null, repo: null, pr: null, workflowName: workflowTitle }) : 'Run');
  const runLabel = $derived(run ? `Run #${run.id.slice(-8)}` : 'Run');
  const metrics = $derived(run ? runMetrics(run, now, !inbox) : undefined);
  const waitingOwner = $derived(run?.waiting_approval && runState === 'needs_you' &&
    (!run.overview?.attention?.[0] || run.overview.attention[0].node_id === run.approval_node_id)
    ? waitingForOwner(sync.approvalRequest, auth.me?.id) : '');
  const badgeWord = $derived(waitingOwner && !stale ? { word: 'Awaiting approval', tone: 'warning' as const } : run && !stale ? runWord(run.overview ?? { state: runState, attention: [] }, { raw: run.status }) : word);
  const crumbs = $derived(viewport.isPhone ? [] : [
    { label: 'Workflows', onclick: onback },
    ...(onopenworkflow ? [{ label: workflowTitle, onclick: onopenworkflow }] : []),
  ]);

  function select(node: string, child: string | null): void {
    askedTab = null;
    onselect(node, child);
  }
  function selectChild(cid: string | null): void {
    if (openStep) select(openStep.id, cid);
  }
  function openStepTab(node: string, tab?: string): void {
    onselect(node, null);
    askedTab = tab ?? null;
  }

  type Primary = { action: 'retry' | 'run-again' | 'resume'; label: string; icon: 'refresh' | 'play'; go: () => void } | null;
  const primary = $derived.by((): Primary => {
    if (!run) return null;
    if (runState === 'failed' && failedNode) return { action: 'retry', label: 'Retry from this step…', icon: 'refresh', go: () => void retryStep(run.id, failedNode, true, { preview: retryPreview(failedNode), stepName: nodeName(failedNode), canRetryOnly: true }) };
    if (runState === 'paused') return { action: 'resume', label: 'Resume', icon: 'play', go: () => void resumeRun(run.id) };
    if ((runState === 'succeeded' || runState === 'canceled') && onrunagain) return { action: 'run-again', label: 'Run again…', icon: 'play', go: () => onrunagain(run) };
    return null;
  });
  const showStop = $derived(runState === 'running' || runState === 'waiting');

  const pinned = $derived(run?.workflow_version && !fellBackToCurrentDef && !defUnavailable ? graph : null);
  function retryPreview(id: string): string {
    if (!pinned) return '';
    const scope = retryScope(pinned, id);
    const retry = new Set(scope.retry);
    const effects = graphSideEffects(pinned).filter(e => retry.has(e.nodeId));
    return [
      `Recompute · ${scope.retry.map(nodeName).join(', ')}`,
      scope.keep.length ? `Keep previous results · ${scope.keep.map(nodeName).join(', ')}` : '',
      ...effects.map(e => `${e.nodeName} · ${e.summary}`),
    ].filter(Boolean).join('\n');
  }

  async function exportMarkdownReport(r: WorkflowRun): Promise<void> {
    const version = pinned;
    const reportTitle = title;
    const workflow = workflowName;
    const ordered = steps;
    let revisions: Awaited<ReturnType<typeof checkoutRevisions>>;
    const final = sync.hasFinalOutput(r) ? sync.finalOutputRaw : null;
    try {
      r = await api.get<WorkflowRun>(`/workflow-runs/${encodeURIComponent(r.id)}`);
      revisions = version ? await checkoutRevisions(version, r, workflowCheckpointPage, workflowCheckpointDetail) : [];
    } catch (e) {
      toastError('Couldn’t export the report', e);
      return;
    }
    const durMs = (r.finished_at ? Date.parse(r.finished_at) : Date.now()) - Date.parse(r.started_at);
    const safeDurMs = Number.isFinite(durMs) ? Math.max(0, durMs) : 0;
    const lines: string[] = [
      `# ${reportTitle}`,
      '',
      `- **Workflow**: ${workflow || r.workflow_id}`,
      `- **Run ID**: \`${r.id}\``,
      `- **Status**: ${word.word || r.status}`,
      `- **Started**: ${r.started_at}`,
      ...(r.finished_at ? [`- **Finished**: ${r.finished_at}`] : []),
      `- **Duration**: ${elapsed(safeDurMs)}`,
      ...(r.error ? ['', '## Error', '', '```', r.error, '```'] : []),
      '',
      ...(revisions.length ? ['## Checkout revisions', '', ...revisions.map(c =>
        `- ${c.repo.replace(/[\r\n]/g, ' ')} · HEAD ${c.head} · Merge base ${c.merge_base ?? 'unavailable'}`), ''] : []),
      '## Steps',
      '',
      '| # | Step | Status | Duration |',
      '|---|------|--------|----------|',
      ...ordered.map((s, idx) => `| ${idx + 1} | ${s.name.replace(/\|/g, '\\|')} | ${s.node.status} | ${s.node.duration_ms != null ? stepDuration(s.node.duration_ms) : '—'} |`),
    ];
    if (final) {
      lines.push('', '## Final Output', '', final);
    }
    downloadBlob(new Blob([lines.join('\n') + '\n'], { type: 'text/markdown;charset=utf-8' }), `run-${r.id}-report.md`);
  }

  // A fresh full read, not the live view (its nodes are summaries after merges).
  async function exportTraceJson(r: WorkflowRun): Promise<void> {
    const version = pinned;
    try {
      const full = await api.get<WorkflowRun>(`/workflow-runs/${encodeURIComponent(r.id)}`);
      const revisions = version ? await checkoutRevisions(version, full, workflowCheckpointPage, workflowCheckpointDetail) : null;
      downloadBlob(new Blob([JSON.stringify({ ...full, checkout_revisions: revisions }, null, 2)], { type: 'application/json;charset=utf-8' }), `run-${r.id}-trace.json`);
    } catch (e) {
      toastError('Couldn’t export the trace', e);
    }
  }

  function copyRunCurl(r: WorkflowRun): void {
    const payload = JSON.stringify({ input: r.input ?? {} }).replace(/'/g, `'\\''`);
    // A token placeholder, never the live one: the command may be pasted anywhere.
    const cmd = `curl -sS -X POST '${baseUrl()}/api/v1/workflows/${encodeURIComponent(r.workflow_id)}/run' -H 'Authorization: Bearer <token>' -H 'Content-Type: application/json' -d '${payload}'`;
    void copyWithToast(cmd, 'curl command');
  }

  // ⌘K while the run is on screen (ux.md §14.5). Approve stays on the card:
  // a publish gate needs its preview read first.
  $effect(() => {
    if (inbox || !run) return;
    const r = run;
    const g = 'Workflows';
    return registry.register('workflows.run', [
      { id: 'workflows.run.copy', title: 'Copy run link', group: g, run: () => void copyWithToast(runDeepLink(window.location, r.workflow_id, r.id), 'Run link') },
      ...(onopenworkflow ? [{ id: 'workflows.run.open', title: 'Open workflow', group: g, run: onopenworkflow }] : []),
      ...(onrunagain ? [{ id: 'workflows.run.again', title: 'Run again with these inputs…', group: g, run: () => onrunagain(r) }] : []),
      ...(primary?.action === 'retry' ? [{ id: 'workflows.run.retry', title: 'Retry step', group: g, run: primary.go }] : []),
      ...(live || ['needs_you', 'paused', 'blocked', 'exhausted'].includes(runState) ? [{ id: 'workflows.run.stop', title: 'Stop run…', group: g, keywords: 'cancel halt', run: () => void stopRun(r.id) }] : []),
    ]);
  });

  function more(): MenuItem[] {
    if (!run) return [];
    const r = run;
    const items: MenuItem[] = [
      { label: 'Copy link', icon: 'link', action: () => void copyWithToast(runDeepLink(window.location, r.workflow_id, r.id), 'Run link') },
    ];
    if (!fellBackToCurrentDef && !defUnavailable && r.workflow_version) {
      items.push({ label: 'Inspect branches and nulls…', icon: 'search', action: () => { inspecting = r.id; } });
    }
    // A phone has no leading Back to runs (its header row holds ☰ or ‹ Run).
    if (viewport.navDrawer) items.unshift({ label: 'All runs', icon: 'chevronLeft', action: onback });
    if (onopenworkflow) items.push({ label: 'Open workflow', icon: 'workbench', action: onopenworkflow });
    if (onrunagain && primary?.action !== 'run-again') items.push({ label: 'Edit inputs & re-run…', icon: 'play', action: () => onrunagain(r) });
    if (runState === 'failed' && failedNode) items.push({ label: 'Retry this step only', icon: 'refresh', action: () => void retryStep(r.id, failedNode, false) });
    if (runState === 'canceled' && steps.some((s) => s.start !== null)) {
      const last = [...steps].reverse().find((s) => s.start !== null)!;
      items.push({ label: 'Retry from this step…', icon: 'refresh', action: () => void retryStep(r.id, last.id, true, { preview: retryPreview(last.id), stepName: last.name, canRetryOnly: last.node.status === 'error' }) });
    }
    if (runState === 'succeeded' && graph.nodes.some((n) => n.kind === 'review_run')) items.push({ label: 'Re-review', icon: 'refresh', action: () => void rereview(r.id) });
    if (runState === 'running' || runState === 'waiting') {
      items.push({ label: 'Pause', icon: 'pause', action: () => void pauseRun(r.id) });
      items.push({ label: 'Add a note for the next step…', icon: 'note', action: () => void steerRun(r.id) });
    }
    items.push(
      { separator: true },
      { label: 'Export report (Markdown)', icon: 'download', action: () => exportMarkdownReport(r) },
      { label: 'Export trace (JSON)', icon: 'file', action: () => void exportTraceJson(r) },
      { label: 'Copy curl', icon: 'terminal', action: () => copyRunCurl(r) },
    );
    if (['needs_you', 'paused', 'blocked', 'exhausted'].includes(runState)) items.push({ separator: true }, { label: 'Stop run…', icon: 'stop', danger: true, action: () => void stopRun(r.id) });
    return items;
  }
</script>

{#snippet runList(run: WorkflowRun)}
  <div class="col">
    {#if sync.checkpointsError}
      <LoadState what="the loop history" variant="compact" error={sync.checkpointsError} empty onretry={() => sync.retryCheckpoints()} />
    {/if}
    <RunOverview {waitingOwner} {graph} {run} {runState} word={word.word} {entries} {sync} {now} {nodeName} {criteria} onopenstep={openStepTab} staleSince={stale ? heardAt : null} {fellBackToCurrentDef} {defUnavailable} {defError} {defRetrying} onretrydef={() => void retryDefinition()} />
    <StepList
      {entries}
      {runState}
      clock={{ start: Date.parse(run.started_at), end: run.finished_at ? Date.parse(run.finished_at) : now }}
      {now}
      {selected}
      result={run.status === 'success' || run.status === 'canceled'}
      compact={viewport.navDrawer}
      onselect={select}
      runId={run.id}
      {graph}
      {checkpoints}
      goal={run.overview?.goal}
      limits={run.limits}
    />
  </div>
{/snippet}

{#if inbox}
  {#if missing}
    <EmptyState variant="panel" icon="workbench" title="This run no longer exists" actionLabel="Back to queue" onaction={onback} />
  {:else if !run}
    <LoadState what="the run" variant="panel" {loading} {error} empty onretry={() => reload++} />
  {:else}
    <div class="summary-head">
      <StatusBadge status={{ key: runState, label: badgeWord.word, tone: badgeWord.tone || (live && !stale ? 'info' : 'neutral'), live: live && !stale }} />
      <span>{metrics}</span>
      <button type="button" class="btn small ghost full-run" onclick={() => onselect(null, null)}>Open run <Icon name="chevronRight" size={12} /></button>
    </div>
    <h2 class="summary-title" dir="auto">{workflowTitle}</h2>
    <div class="summary-actions">
      {#if primary}
        <button class="btn" data-testid="inbox-run-action" onclick={primary.go}><Icon name={primary.icon} size={13} />{primary.label}</button>
      {:else if runState === 'queued'}
        <button class="btn" onclick={() => void cancelQueued(run.id)}>Cancel run</button>
      {:else if showStop}
        <button class="btn danger" onclick={() => void stopRun(run.id)}><Icon name="stop" size={12} /> Stop run…</button>
      {/if}
      {#if onopenworkflow}<button class="btn ghost" onclick={onopenworkflow}>Open workflow</button>{/if}
    </div>
    {@render runList(run)}
  {/if}
{:else}
<PageHeader title={pushed ? (openStep?.name ?? 'Result') : runLabel} subtitle={metrics} class="wf-run-header" {crumbs} {more}>
  {#snippet titleContent()}
    {#if pushed}{openStep?.name ?? 'Result'}{:else}<span title={run ? `${title} · ${run.id}` : undefined}>{runLabel}</span>{/if}
  {/snippet}
  {#snippet badge()}
    {#if run}
      <StatusBadge status={{ key: runState, label: badgeWord.word, tone: badgeWord.tone || (runState === 'running' && !stale ? 'info' : 'neutral'), live: runState === 'running' && !stale }} testid="wf-run-status" />
    {/if}
  {/snippet}
  {#snippet actions()}
    {#if run}
      {#if !viewport.isPhone}<button type="button" class="icon-btn" data-overflow="1" data-icon="link" data-label="Copy link" aria-label="Copy link" title="Copy link" onclick={() => void copyWithToast(runDeepLink(window.location, run.workflow_id, run.id), 'Run link')}><Icon name="link" size={13} /></button>{/if}
      {#if runState === 'queued'}
        <button type="button" class="btn" data-testid="wf-run-cancel" data-icon="x" data-label="Cancel run" onclick={() => void cancelQueued(run.id)}>Cancel run</button>
      {:else if showStop}
        <button type="button" class="btn danger" data-testid="wf-run-stop" data-label="Stop run…" data-overflow="-1" data-icon="stop" onclick={() => void stopRun(run.id)}><Icon name="stop" size={13} />Stop run…</button>
      {/if}
      {#if runState === 'failed' && onrunagain && !viewport.isPhone}
        <button type="button" class="btn" data-testid="wf-run-edit-rerun" data-icon="edit" data-label="Edit inputs & re-run…" onclick={() => onrunagain(run)}>Edit inputs &amp; re-run…</button>
      {/if}
      {#if primary}
        <button type="button" class="btn primary" aria-label={primary.label} title={primary.label} data-testid="wf-run-primary" data-action={primary.action} onclick={primary.go}><Icon name={primary.icon} size={13} />{#if !viewport.isPhone}{primary.label}{/if}</button>
      {/if}
    {/if}
  {/snippet}
</PageHeader>

<PageBody padded={false} fill>
  <div class="layout" data-testid="wf-run-page" data-run-id={runId} data-state={runState}>
    {#if missing}
      <EmptyState variant="page" icon="workbench" title="This run no longer exists" body="It may have been deleted with its workflow." actionLabel="Go to Runs" onaction={onback} headingLevel={2} />
    {:else if !run}
      <LoadState what="the run" variant="page" {loading} {error} empty onretry={() => reload++} />
    {:else}
      <!-- The run (overview + steps) is the list pane; the open step beside it.
           Hide Run (⋯ / ⌘B, or the step's Maximize) gives the step the page. -->
      <ListDetail module="workflows" pane="run" name="Run" wide open={pushed} onback={() => onselect(null, null)}>
        {#snippet list()}
          {#if viewport.navDrawer}
            <!-- The run owns the phone header so its badge and actions stay visible. -->
            <aside class="run-list" aria-label="Run" data-testid="wf-run-column">{@render runList(run)}</aside>
          {:else}
            <ListPane testid="wf-run-column">{@render runList(run)}</ListPane>
          {/if}
        {/snippet}
        <div class="pane-col">
          {#if openStep && run.overview?.goal}
            {@const goal = run.overview.goal}
            <GoalSummary name="Workflow goal" status={badgeWord.word}
              objective={workflowTitle.replace(/^Goal · /, '')} progress={run.overview.headline}
              detail={[`Iteration ${goal.iteration} of ${goal.max_iterations} · ${goal.criteria_met} of ${goal.criteria_total} criteria met`, assignment].filter(Boolean).join('\n\n')}
              waiting={goal.awaiting?.length ? 'Needs you' : null} action="Criteria" onaction={() => openStepTab(RESULT, 'criteria')} />
          {/if}
          <StepPane onsource={(id) => openStepTab(id ?? RESULT, id === null ? 'input' : 'output')} {pinned} {retryPreview} {run} {sync} {workspaceId} {runState} cardNode={pushed || runState !== 'failed' ? null : failedNode} step={openStep} childId={selected.child} stepNo={openStep ? stepNumber(steps, openStep) : null} stepCount={steps.length} {now} tab={askedTab} {criteria} onselectchild={openStep ? selectChild : undefined} onprev={goPrevStep} onnext={goNextStep} hasPrev={hasPrevStep} hasNext={hasNextStep} />
        </div>
      </ListDetail>
    {/if}
  </div>
</PageBody>
{#if inspecting === runId && run && !fellBackToCurrentDef && !defUnavailable}
  <BranchInspector {runId} {graph} onclose={() => inspecting = null}
    onopen={(id) => { inspecting = null; openStepTab(id ?? RESULT, id === null ? 'input' : 'output'); }} />
{/if}
{/if}

<style>
  .summary-head, .summary-actions { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); color: var(--text-dim); font-size: var(--fs-s); }
  .summary-title { margin-block: var(--sp-3); font-size: var(--fs-xl); overflow-wrap: anywhere; }
  .summary-actions { margin-block-end: var(--sp-4); }
  .full-run { margin-inline-start: auto; color: var(--accent-text); }

  :global(.wf-run-header .ph-title-text) { font-size: var(--fs-xl); font-weight: 600; }
  :global(.wf-run-header .ph-sub) { font-variant-numeric: tabular-nums; }
  .layout {
    font-variant-numeric: tabular-nums;
    display: flex;
    flex: 1;
    min-block-size: 0;
    min-inline-size: 0;
  }
  .col,
  .pane-col {
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
    min-block-size: 0;
  }
  .col {
    padding-block: var(--sp-3) var(--sp-6);
  }
  .run-list {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    padding-inline: var(--sp-4);
  }
  .pane-col {
    flex: 1;
    min-inline-size: 0;
    overflow-y: auto;
    padding: var(--sp-6);
  }
  /* When the open tab is a live Threads conversation, lock the outer column so
     ONLY Threads' own `.rt-scroll` scrolls — no nested scroller fighting it. */
  .pane-col:has(:global([data-conv-thread='1'])) {
    overflow: hidden;
  }
  @media (max-width: 640px) {
    .pane-col {
      padding: var(--sp-5);
    }
  }
</style>
