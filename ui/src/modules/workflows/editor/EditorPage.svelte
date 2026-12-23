<script lang="ts">
  // One workflow's editor (ux.md §9; a lazy chunk): the canvas drawn top to
  // bottom and fitted on open, the inspector as the page's Detail pane (its
  // views: Step / Workflow · Triggers · Instructions · Versions; ⓘ or ⌥⌘B
  // closes it; on a phone a full-width sheet over a read-only outline whose
  // Done saves the step and ✕ puts it back), one Save (⌘S, "Unsaved", the
  // version lock) and Run… (the start form). Validation is one line above the
  // canvas and names its step. A live run of this workflow (or the run it was
  // opened from) lays its step states over the cards (EditorRunBar).
  import { onDestroy, untrack } from 'svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { api } from '../../../lib/api/client';
  import { copyWithToast } from '../../../lib/clipboard';
  import { listWorkflowVersions, restoreWorkflowVersion } from '../../../lib/api/workflows';
  import type { NodeTypeSpec, Workflow, WorkflowEdge, WorkflowGraph, WorkflowNode, WorkflowTrigger, WorkflowValidationIssue, WorkflowVersionSummary } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { guardUnsaved } from '../../../lib/leaveGuard';
  import { loadErrorText } from '../../../lib/loadError'; import { safeJsonParseResult } from '../../../lib/safeJson';
  import { defaultAgentProvider } from '../../../lib/providers';
  import { router } from '../../../lib/router.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { nextEdgeId } from '../canvasGeometry';
  import { graphHasDbQuery } from '../sideEffects';
  import { clearTriggerDraft } from '../triggerForm';
  import TriggersPanel from '../TriggersPanel.svelte';
  import EdgeInspector from '../inspector/EdgeInspector.svelte';
  import type { RawParamsDraft } from '../inspector/RawParams.svelte';
  import StepInspector from '../inspector/StepInspector.svelte';
  import { InspectorOptions } from '../inspector/options.svelte';
  import { newStepParams, withParam } from '../inspector/util';
  import Modal from '../../../lib/components/Modal.svelte';
  import DetailPane from '../../../lib/components/side/DetailPane.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import StartRunModal from '../runs/StartRunModal.svelte';
  import { workflowsUi } from '../workflowsUiState.svelte';
  import { deleteWorkflow, duplicateWorkflow, renameWorkflow } from '../list/workflowActions';
  import { autoLayout } from './autoLayout';
  import EditorCanvas from './EditorCanvas.svelte';
  import { computeLocalBlockers, insertStepOnEdgeGraph, mergeNewestVersions, PANELS, pasteNodeIntoGraph, type Panel } from './editorHelpers';
  import EditorInstructionsPanel from './EditorInstructionsPanel.svelte';
  import EditorProblemsBar from './EditorProblemsBar.svelte';
  import { duplicateStepNode, GraphHistory } from './graphHistory';
  import PhoneOutline from './PhoneOutline.svelte';
  import { issueBlocks, wireAfter } from './stepRules';
  import { formatWorkflowText } from './versionCompare';
  import VersionCompareModal from './VersionCompareModal.svelte';
  import { plural } from '../../../lib/plural';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { runRoutePath } from '../runRoute';
  import { EditorRunView } from './editorRun.svelte';
  import EditorRunBar from './EditorRunBar.svelte';
  import EditorVersionsPanel from './EditorVersionsPanel.svelte';
  import Notice from '../../../lib/components/Notice.svelte';
  import { SavedElsewhere } from './savedElsewhere.svelte';
  import { defaultsLine } from './nodeSummary';
  import { problemText } from './problemText';

  interface Props {
    workflowId: string;
    /** "Runs of this workflow": the Runs tab, filtered. */
    onrunsof?: (workflowId: string) => void;
    ondeleted?: (workflowId: string) => void;
  }
  let { workflowId, onrunsof, ondeleted }: Props = $props();

  let wf = $state.raw<Workflow | null>(null);
  let graph = $state.raw<WorkflowGraph>({ nodes: [], edges: [] });
  let types = $state.raw<NodeTypeSpec[]>([]);
  let triggers = $state.raw<WorkflowTrigger[]>([]);
  let triggersError = $state<string | null>(null);
  let loadError = $state<string | null>(null);
  let dirty = $state(false);
  let editSeq = 0;
  let validateSeq = 0;
  let loadSeq = 0;
  let loadAc: AbortController | null = null;
  let phoneDraft = $state<WorkflowNode | null>(null);
  let phoneDraftDirty = $state(false);
  let rawDrafts = $state<Record<string, RawParamsDraft>>({});
  let triggerDraftDirty = $state(false);
  let conflictTheirs = $state.raw<Workflow | null>(null);
  let selectedId = $state<string | null>(null);
  let selectedEdgeId = $state<string | null>(null);
  let issues = $state.raw<WorkflowValidationIssue[]>([]);
  let blockers = $state.raw<{ text: string; nodeId: string | null }[]>([]);
  let showProblems = $state(false);
  let panel = $state<'instructions' | 'triggers' | 'versions' | null>(null);
  let starting = $state(false);
  let saving = $state(false);
  let instructions = $state('');
  let compareVersion = $state<number | null>(null);
  let focusRequest = $state.raw<{ id: string; seq: number } | null>(null);
  let focusSeq = 0;
  let copiedNode = $state.raw<WorkflowNode | null>(null);
  let histVer = $state(0);
  const history = new GraphHistory(50);
  const canUndo = $derived((void histVer, history.canUndo));
  const canRedo = $derived((void histVer, history.canRedo));
  /** "Open the prompt in a larger editor": one text param of the selected step. */
  let zoom = $state.raw<{ field: string; label: string } | null>(null);
  const pickers = new InspectorOptions();
  const runView = new EditorRunView(() => workflowId, () => graph, usePageActive());
  const openRun = (runId: string, nodeId?: string): void => router.go(runRoutePath(workflowId, runId, nodeId));
  const defaultProvider = $derived(defaultAgentProvider());
  const phone = $derived(viewport.navDrawer);
  /** Desktop / tablet: the inspector is open (ⓘ, ⌥⌘B, its ✕). */
  let inspectorOpen = $state(true);
  function showPanel(p: Panel | null): void {
    inspectorOpen = true;
    if (p === 'versions') void openVersions();
    else panel = p;
  }

  async function reloadTriggers(): Promise<void> {
    const id = workflowId, seq = ++triggersSeq;
    triggersError = null;
    try {
      const next = await api.get<WorkflowTrigger[]>(`/workflows/${encodeURIComponent(id)}/triggers`);
      if (seq === triggersSeq && workflowId === id) triggers = next;
    } catch (e) {
      if (seq === triggersSeq && workflowId === id) triggersError = loadErrorText(e);
    }
  }
  async function load(): Promise<void> {
    loadAc?.abort();
    const ac = new AbortController();
    loadAc = ac;
    const seq = ++loadSeq;
    const targetId = workflowId;
    loadError = null;
    triggersError = null;
    try {
      const [w, t, tr] = await Promise.all([
        api.get<Workflow>(`/workflows/${encodeURIComponent(targetId)}`, ac.signal),
        api.get<NodeTypeSpec[]>('/workflows/node-types', ac.signal),
        api.get<WorkflowTrigger[]>(`/workflows/${encodeURIComponent(targetId)}/triggers`, ac.signal).catch((e) => {
          if (seq === loadSeq && !ac.signal.aborted) triggersError = loadErrorText(e);
          return [] as WorkflowTrigger[];
        }),
      ]);
      if (seq !== loadSeq || ac.signal.aborted || workflowId !== targetId) return;
      apply(w);
      types = t;
      triggers = tr;
    } catch (e) {
      if (seq === loadSeq && !ac.signal.aborted) loadError = loadErrorText(e);
    }
  }
  onDestroy(() => loadAc?.abort());
  function apply(w: Workflow): void {
    wf = w;
    graph = structuredClone(w.graph);
    instructions = w.instructions ?? '';
    dirty = false;
    editSeq = 0;
    phoneDraft = null;
    phoneDraftDirty = false;
    rawDrafts = {};
    conflictTheirs = null;
    issues = [];
    blockers = [];
    history.reset();
    histVer++;
  }
  $effect(() => {
    void workflowId;
    untrack(() => void load());
  });
  function dropGoneSelection(next: WorkflowGraph): void {
    if (selectedId && !next.nodes.some((n) => n.id === selectedId)) selectedId = null;
    if (selectedEdgeId && !next.edges.some((e) => e.id === selectedEdgeId)) selectedEdgeId = null;
  }
  /** A newer save replaced the graph; the step sheet a phone was reading shows it too. */
  function keepSelection(w: Workflow): void {
    dropGoneSelection(w.graph);
    if (phone && selectedId && !panel) phoneDraft = structuredClone(w.graph.nodes.find((n) => n.id === selectedId) ?? null);
  }
  const elsewhere = new SavedElsewhere({
    current: () => (wf?.id === workflowId ? wf : null),
    busy: () => saving || starting || zoom !== null || compareVersion !== null || conflictTheirs !== null,
    unsaved: () => hasUnsaved,
    show: (w) => { apply(w); keepSelection(w); },
    rename: (w) => { if (wf) wf = { ...wf, name: w.name, description: w.description, updated_at: w.updated_at }; },
    added: () => { if (panel === 'versions') void openVersions(undefined, true); },
  });
  elsewhere.start();
  // A production db_query gets its outward mark on the canvas.
  $effect(() => { if (wf && graphHasDbQuery(graph)) pickers.dbConnections.ensure(wf.workspace_id); });
  const instructionsDirty = $derived(!!wf && instructions !== (wf.instructions ?? ''));
  const hasRawError = $derived(Object.keys(rawDrafts).length > 0);
  const phoneSheetDirty = $derived(phoneDraftDirty || (!!phoneDraft && !!rawDrafts[phoneDraft.id]));
  const hasUnsaved = $derived(dirty || instructionsDirty || phoneDraftDirty || hasRawError);
  $effect(() => guardUnsaved(() => hasUnsaved || triggerDraftDirty, { what: wf ? `“${wf.name}”` : 'this workflow' }));

  const selected = $derived(selectedId ? graph.nodes.find((n) => n.id === selectedId) ?? null : null);
  const activeStep = $derived(phone && phoneDraft ? phoneDraft : selected);
  const selectedEdge = $derived(selectedEdgeId ? graph.edges.find((e) => e.id === selectedEdgeId) ?? null : null);
  const zoomValue = $derived(zoom && activeStep ? (activeStep.params as Record<string, unknown> | null)?.[zoom.field] : undefined);
  const zoomText = $derived(typeof zoomValue === 'string' ? zoomValue : zoomValue == null ? '' : JSON.stringify(zoomValue, null, 2));
  const invalid = $derived(Object.fromEntries(issues.filter((i) => i.node_id).map((i) => [i.node_id!, i.message])));
  const problems = $derived([
    ...blockers.map((b) => ({ text: b.text, nodeId: b.nodeId, warning: false })),
    ...issues.map((i) => ({ text: problemText(i, graph), nodeId: i.node_id ?? null, edgeId: i.edge_id ?? null, warning: i.class === 'warning' })),
  ]);
  const onlyWarnings = $derived(problems.every((p) => p.warning));

  function pushHistory(snap: WorkflowGraph, opts?: { coalesceKey?: string }): void {
    history.push(snap, opts);
    histVer++;
  }
  function edit(mutate: (n: WorkflowNode) => void): void {
    if (phone && phoneDraft) {
      mutate(phoneDraft);
      phoneDraftDirty = true;
      return;
    }
    if (!selected) return;
    const id = selected.id;
    history.pushLazy(() => $state.snapshot(graph), { coalesceKey: `node:${id}` });
    histVer++;
    const nextNode = structuredClone(selected); mutate(nextNode);
    graph = { ...graph, nodes: graph.nodes.map((n) => (n.id === id ? nextNode : n)) };
    clearIssues((i) => i.node_id === id); editSeq++; dirty = true;
  }
  /** A changed step or connection drops its validation marks until the next check. */
  function clearIssues(match: (i: WorkflowValidationIssue) => boolean): void {
    if (issues.some(match)) issues = issues.filter((i) => !match(i));
  }
  function editEdge(mutate: (e: WorkflowEdge) => void): void {
    if (!selectedEdge) return;
    const id = selectedEdge.id;
    history.pushLazy(() => $state.snapshot(graph), { coalesceKey: `edge:${id}` });
    histVer++;
    const nextEdge = { ...selectedEdge }; mutate(nextEdge);
    graph = { ...graph, edges: graph.edges.map((e) => (e.id === id ? nextEdge : e)) };
    clearIssues((i) => i.edge_id === id); editSeq++; dirty = true;
  }
  function connect(source: string, target: string): void {
    if (source === target || graph.edges.some((e) => e.source === source && e.target === target)) return;
    pushHistory($state.snapshot(graph));
    graph = { ...graph, edges: [...graph.edges, { id: nextEdgeId(graph.edges, source, target), source, target }] };
    editSeq++;
    dirty = true;
  }
  function setRawDraft(nodeId: string, next: RawParamsDraft | null): void {
    if (!next) {
      if (nodeId in rawDrafts) {
        const copy = { ...rawDrafts };
        delete copy[nodeId];
        rawDrafts = copy;
      }
      return;
    }
    rawDrafts = { ...rawDrafts, [nodeId]: next };
  }
  function deleteNode(id: string): void {
    const target = graph.nodes.find((n) => n.id === id);
    if (!target || target.kind === 'manual_trigger') return;
    pushHistory($state.snapshot(graph));
    graph = { ...graph, nodes: graph.nodes.filter((n) => n.id !== id), edges: graph.edges.filter((e) => e.source !== id && e.target !== id) };
    setRawDraft(id, null);
    if (selectedId === id) selectedId = null;
    editSeq++;
    dirty = true;
  }
  async function duplicateNode(id: string): Promise<void> {
    if (phone && phoneSheetDirty) {
      const discard = await confirmer.ask('Discard unsaved edits to this step and open the duplicated step?', {
        title: 'Unsaved step changes',
        confirmLabel: 'Discard & duplicate',
        cancelLabel: 'Keep editing',
        danger: true,
      });
      if (!discard) return;
    }
    const snap = $state.snapshot(graph);
    const res = duplicateStepNode(snap, id);
    if (!res) return;
    pushHistory(snap);
    graph = res.graph;
    editSeq++;
    dirty = true;
    selectedEdgeId = null;
    panel = null;
    if (phone) {
      openSheet(res.newNodeId);
    } else {
      selectedId = res.newNodeId;
      inspectorOpen = true;
    }
  }
  function pasteCopiedNode(): void {
    if (!copiedNode || copiedNode.kind === 'manual_trigger') return;
    const snap = $state.snapshot(graph);
    const res = pasteNodeIntoGraph(snap, copiedNode, selectedId, wireAfter);
    pushHistory(snap);
    graph = res.graph;
    selectedId = res.newNodeId;
    selectedEdgeId = null;
    panel = null;
    inspectorOpen = true;
    editSeq++;
    dirty = true;
  }
  function deleteEdge(id: string): void {
    pushHistory($state.snapshot(graph));
    graph = { ...graph, edges: graph.edges.filter((e) => e.id !== id) };
    if (selectedEdgeId === id) selectedEdgeId = null;
    editSeq++;
    dirty = true;
  }
  /** "+ Step": after the selected step (else the last one), wired in. */
  function addStep(t: NodeTypeSpec): void {
    pushHistory($state.snapshot(graph));
    const id = `${t.kind}-${Math.random().toString(36).slice(2, 7)}`;
    const layers = autoLayout(graph).layers;
    const after = selectedId ?? layers.at(-1)?.at(-1) ?? null;
    const nextNodes = [...graph.nodes, { id, kind: t.kind, name: t.label, x: 0, y: 0, params: newStepParams(t.kind) }];
    const edges: { id: string }[] = [...graph.edges];
    const nextEdges = wireAfter(graph.edges, after, id, (s, tg) => {
      const eid = nextEdgeId(edges, s, tg);
      edges.push({ id: eid });
      return eid;
    });
    graph = { ...graph, nodes: nextNodes, edges: nextEdges };
    selectedId = id;
    selectedEdgeId = null;
    panel = null;
    inspectorOpen = true;
    editSeq++;
    dirty = true;
  }
  /** Insert a step in the middle of an existing edge (preserving its condition on the incoming half). */
  function insertOnEdge(edgeId: string, t: NodeTypeSpec): void {
    const snap = $state.snapshot(graph);
    const res = insertStepOnEdgeGraph(snap, edgeId, t);
    if (!res) return;
    pushHistory(snap);
    graph = res.graph;
    selectedId = res.newNodeId;
    selectedEdgeId = null;
    panel = null;
    inspectorOpen = true;
    editSeq++;
    dirty = true;
  }
  function restoreGraphSnapshot(next: WorkflowGraph | null): void {
    histVer++;
    if (!next) return;
    const nodeIds = new Set(next.nodes.map((n) => n.id));
    rawDrafts = Object.fromEntries(Object.entries(rawDrafts).filter(([id]) => nodeIds.has(id)));
    graph = next;
    dropGoneSelection(next);
    editSeq++;
    dirty = true;
  }
  function undoGraph(): void { restoreGraphSnapshot(history.undo($state.snapshot(graph))); }
  function redoGraph(): void { restoreGraphSnapshot(history.redo($state.snapshot(graph))); }
  function focusEdgeProblem(edgeId: string): void {
    const e = graph.edges.find((x) => x.id === edgeId);
    if (!e) return;
    focusProblem(e.source);
    selectedId = null;
    selectedEdgeId = edgeId;
  }
  function focusProblem(nodeId: string): void {
    selectedId = nodeId;
    selectedEdgeId = null;
    panel = null;
    inspectorOpen = true;
    focusRequest = { id: nodeId, seq: ++focusSeq };
  }
  function stepMenu(e: MouseEvent): void {
    const items: MenuItem[] = types.filter((t) => t.kind !== 'manual_trigger').map((t) => ({ label: t.label, hint: t.category, title: t.description, action: () => addStep(t) }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { filter: true, filterPlaceholder: 'Find a step…' });
  }

  /** What blocks a save on this side: invalid raw JSON, continuers that clash, skills not installed. */
  function localBlockers(target: WorkflowGraph = graph): { text: string; nodeId: string | null }[] {
    return computeLocalBlockers(target, defaultProvider, (p) => {
      const rows = pickers.skills.rows(p);
      return rows ? new Set(rows.map((r) => r.name)) : null;
    }, rawDrafts);
  }
  async function copyLocalDraft(): Promise<void> {
    await copyWithToast(formatWorkflowText(graph, instructions), 'Workflow draft');
  }
  async function save(overrideGraph?: WorkflowGraph): Promise<boolean> {
    if (!wf || saving) return false;
    const id = wf.id;
    const targetGraph = overrideGraph ?? graph;
    blockers = localBlockers(targetGraph);
    if (blockers.length) {
      showProblems = true;
      const badRaw = Object.keys(rawDrafts)[0];
      if (badRaw && !phone) focusProblem(badRaw);
      toasts.error(phone ? 'Not saved — resolve the problems shown' : 'Not saved — resolve the problems above the canvas');
      return false;
    }
    saving = true;
    // Snapshot graph, instructions, and version BEFORE async validation so concurrent edits/saves cannot bypass the version lock.
    const submitted = overrideGraph ? structuredClone(overrideGraph) : $state.snapshot(graph);
    const seqAtSave = editSeq;
    const expectedVersion = wf.version;
    const submittedInstructions = instructionsDirty ? instructions : undefined;
    const seq = ++validateSeq;
    try {
      const check = await api.post<{ valid: boolean; issues: WorkflowValidationIssue[] }>(`/workflows/${encodeURIComponent(id)}/validate`, { graph: submitted });
      if (workflowId !== id) return false;
      const found = check.issues ?? [];
      if (seq === validateSeq) issues = found; // else a newer check's marks stay
      // A draft saves with its run issues (DR-028); only a save issue stops it.
      if (found.some((i) => issueBlocks(i, 'save'))) {
        showProblems = true;
        toasts.error(phone ? 'Not saved — resolve the problems shown' : 'Not saved — resolve the problems above the canvas');
        return false;
      }
      const ok = await workflowsUi.saveGraph(
        id,
        submitted,
        expectedVersion,
        (w) => { wf = w; },
        apply,
        submittedInstructions,
        { oncompare: (theirs) => (conflictTheirs = theirs), oncopy: copyLocalDraft },
      );
      if (ok && !overrideGraph && editSeq === seqAtSave) dirty = false;
      if (ok) toasts.success('Saved');
      return ok;
    } catch (e) {
      toastError('Couldn’t save the workflow', e);
      return false;
    } finally {
      saving = false;
    }
  }
  function isEditableTarget(target: EventTarget | null): boolean {
    if (!(target instanceof HTMLElement)) return false;
    const tag = target.tagName;
    return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || target.isContentEditable;
  }
  function hasOpenModal(): boolean {
    if (starting || compareVersion !== null || zoom !== null) return true;
    return typeof document !== 'undefined' && document.querySelector('[role="dialog"]') !== null;
  }
  function onKey(e: KeyboardEvent): void {
    if (!(e.metaKey || e.ctrlKey) || e.altKey) return;
    const key = e.key.toLowerCase();
    // The prompt zoom is part of editing: ⌘S saves there too.
    if (key === 's' && (zoom !== null || !hasOpenModal())) {
      e.preventDefault();
      void save();
      return;
    }
    if (hasOpenModal()) return;
    if (isEditableTarget(e.target)) return;
    if (key === 'z' && !e.shiftKey) {
      e.preventDefault();
      undoGraph();
    } else if ((key === 'z' && e.shiftKey) || (key === 'y' && !e.metaKey)) {
      e.preventDefault();
      redoGraph();
    } else if (key === 'd' && selected && selected.kind !== 'manual_trigger') {
      e.preventDefault();
      duplicateNode(selected.id);
    } else if (key === 'c' && selected && selected.kind !== 'manual_trigger' && !window.getSelection()?.toString()) {
      e.preventDefault();
      copiedNode = $state.snapshot(selected);
      toasts.info(`Copied “${selected.name || selected.kind}”`);
    } else if (key === 'v' && copiedNode) {
      e.preventDefault();
      pasteCopiedNode();
    }
  }

  let versions = $state.raw<WorkflowVersionSummary[] | null>(null);
  let versionsError = $state<string | null>(null);
  let versionsMoreError = $state<string | null>(null);
  let versionsLoadingMore = $state(false);
  let versionsMore = $state(false), versionsSeq = 0, triggersSeq = 0;
  const VERSION_PAGE = 30;
  $effect(() => { void workflowId; versionsSeq++; triggersSeq++; });
  /** `quiet`: a version was added while the list is open; older pages stay. */
  async function openVersions(before?: number, quiet = false): Promise<void> {
    const targetId = workflowId, seq = ++versionsSeq;
    if (!quiet) { panel = 'versions'; versionsError = null; }
    try {
      const page = await listWorkflowVersions(targetId, { limit: VERSION_PAGE, beforeVersion: before });
      if (seq !== versionsSeq || workflowId !== targetId) return;
      if (quiet && versions?.length) { versions = mergeNewestVersions(page, versions); return; }
      const seen = before !== undefined ? new Set((versions ?? []).map((v) => v.id)) : null;
      versions = seen ? [...(versions ?? []), ...page.filter((x) => !seen.has(x.id))] : page;
      versionsMore = page.length === VERSION_PAGE;
    } catch (e) { if (!quiet && seq === versionsSeq && workflowId === targetId) versionsError = loadErrorText(e); }
  }
  async function loadOlderVersions(): Promise<void> {
    const cursor = versions?.at(-1)?.version;
    if (cursor === undefined || versionsLoadingMore) return;
    const targetId = workflowId;
    versionsLoadingMore = true;
    versionsMoreError = null;
    try {
      const page = await listWorkflowVersions(targetId, { limit: VERSION_PAGE, beforeVersion: cursor });
      if (workflowId !== targetId) return;
      const seen = new Set((versions ?? []).map((x) => x.id));
      versions = [...(versions ?? []), ...page.filter((x) => !seen.has(x.id))];
      versionsMore = page.length === VERSION_PAGE;
    } catch (e) {
      if (workflowId === targetId) versionsMoreError = loadErrorText(e);
    } finally {
      versionsLoadingMore = false;
    }
  }
  async function restore(v: number): Promise<void> {
    if (saving) return;
    const id = workflowId;
    const draft = () => JSON.stringify([editSeq, instructions, rawDrafts, phoneDraft]);
    const confirmed = draft();
    if (hasUnsaved) {
      const choice = await confirmer.choose(
        `You have unsaved edits. Save them first, or discard them before restoring version ${v}?`,
        {
          title: `Restore version ${v}?`,
          options: [
            { value: 'save', label: 'Save & restore', kind: 'primary' },
            { value: 'discard', label: 'Discard & restore', kind: 'danger' }, // ui-guards: allow
          ],
        },
      );
      if (!choice.value) return;
      if (choice.value === 'save' && (!(await save()) || hasUnsaved)) return;
    } else {
      if (!(await confirmer.ask(`The workflow goes back to version ${v}, saved as a new version. The current one stays in Versions.`, { title: `Restore version ${v}?`, confirmLabel: 'Restore' }))) return;
    }
    if (id !== workflowId || saving || confirmed !== draft()) return;
    saving = true;
    try {
      const w = await restoreWorkflowVersion(id, v);
      if (id === workflowId) {
        // Keep the old base version so saving a newer edit goes through conflict recovery.
        if (confirmed !== draft()) { toasts.warn('Version restored. Your newer edits are still open.'); return; }
        apply(w);
        void openVersions();
      }
    } catch (e) {
      toastError('Couldn’t restore that version', e);
    } finally { saving = false; }
  }
  async function rename(): Promise<void> {
    const target = wf;
    const w = target && (await renameWorkflow(target, target.version));
    if (w && target && wf?.id === target.id && workflowId === target.id) wf = { ...wf, name: w.name, version: w.version ?? wf.version };
  }
  async function duplicate(): Promise<void> {
    const target = wf;
    const copy = target && (await duplicateWorkflow(target.workspace_id, target));
    if (copy && target && wf?.id === target.id && workflowId === target.id) router.go(`workflows/${copy.id}`);
  }
  const more = (): MenuItem[] => [
    { label: 'Runs of this workflow', icon: 'clock', action: () => onrunsof?.(workflowId) },
    ...(runView.runId ? [] : [{ label: 'Show the last run on the canvas', icon: 'play' as const, action: () => void runView.recent(1).then((r) => { if (r[0]) void runView.show(r[0].id); else toasts.info('This workflow hasn’t run yet'); }, (e) => toastError('Couldn’t list the runs', e)) }]),
    { label: 'Optimize…', icon: 'zap', action: () => router.go(`workflows/${workflowId}/optimize`) },
    { separator: true },
    ...PANELS.map((p): MenuItem => ({ label: p.label, checked: panel === p.id && (phone || inspectorOpen), action: () => showPanel(p.id) })),
    { separator: true },
    { label: 'Validate', action: () => void validate() },
    { label: 'Rename…', action: () => void rename() },
    { label: 'Duplicate', icon: 'copy', action: () => void duplicate() },
    { separator: true },
    { label: 'Delete workflow…', icon: 'trash', danger: true, action: async () => { const target = wf; if (target && (await deleteWorkflow(target))) { clearTriggerDraft(target.id); if (wf?.id === target.id && workflowId === target.id) { dirty = false; phoneDraftDirty = false; triggerDraftDirty = false; rawDrafts = {}; instructions = target.instructions ?? ''; ondeleted?.(target.id); } } } },
  ];
  async function validate(): Promise<void> {
    const seq = ++validateSeq, id = workflowId;
    let targetGraph = graph;
    if (phone && phoneDraft) {
      const draftSnap = $state.snapshot(phoneDraft);
      const prevSnap = $state.snapshot(graph);
      const idx = prevSnap.nodes.findIndex((n) => n.id === draftSnap.id);
      if (idx >= 0) {
        targetGraph = structuredClone(prevSnap);
        targetGraph.nodes[idx] = structuredClone(draftSnap);
      }
    }
    blockers = localBlockers(targetGraph);
    try {
      const found = (await api.post<{ valid: boolean; issues: WorkflowValidationIssue[] }>(`/workflows/${encodeURIComponent(id)}/validate`, { graph: targetGraph })).issues ?? [];
      if (seq !== validateSeq || id !== workflowId) return; // a newer check or save answers instead
      issues = found;
      if (!problems.length) toasts.success('No problems found');
      else showProblems = true;
    } catch (e) {
      toastError('Couldn’t validate the workflow', e);
    }
  }

  // Phone: the inspector sheet edits an isolated local draft until Done saves it; graph dirty stays independent.
  function openSheet(id: string): void {
    const node = graph.nodes.find((n) => n.id === id);
    if (!node) return;
    phoneDraftDirty = false;
    phoneDraft = structuredClone($state.snapshot(node));
    selectedId = id; panel = null;
  }
  async function cancelSheet(): Promise<void> {
    if (phoneSheetDirty) {
      const discard = await confirmer.ask('You have unsaved edits to this step. Keep editing or discard them?', {
        title: 'Unsaved step changes',
        confirmLabel: 'Discard',
        cancelLabel: 'Keep editing',
        danger: true,
      });
      if (!discard) return;
    }
    if (phoneDraft) setRawDraft(phoneDraft.id, null);
    phoneDraft = null; phoneDraftDirty = false; selectedId = null; panel = null;
    blockers = localBlockers(); issues = []; if (!blockers.length) showProblems = false;
  }
  const inspectorTitle = $derived(
    panel ? PANELS.find((p) => p.id === panel)!.label : activeStep ? activeStep.name || activeStep.kind : selectedEdge ? 'Connection' : (wf?.name ?? 'Workflow'),
  );
  async function doneSheet(): Promise<void> {
    if (phoneDraft && rawDrafts[phoneDraft.id]) {
      toasts.error('Fix the invalid JSON in Params before saving');
      return;
    }
    if (phoneDraft) {
      const targetId = workflowId, draftSnap = $state.snapshot(phoneDraft), prevSnap = $state.snapshot(graph);
      const idx = prevSnap.nodes.findIndex((n) => n.id === draftSnap.id);
      if (idx >= 0 && JSON.stringify(prevSnap.nodes[idx]) !== JSON.stringify(draftSnap)) {
        const candidate = structuredClone(prevSnap);
        candidate.nodes[idx] = structuredClone(draftSnap);
        const seqAtSave = editSeq;
        if (!(await save(candidate)) || workflowId !== targetId) return;
        const liveIdx = graph.nodes.findIndex((n) => n.id === draftSnap.id);
        if (liveIdx >= 0) { pushHistory($state.snapshot(graph)); graph = { ...graph, nodes: graph.nodes.map((n, i) => (i === liveIdx ? draftSnap : n)) }; editSeq++; }
        if (editSeq === seqAtSave + 1) dirty = false;
        // Edits typed while saving stay open and unsaved.
        if (phoneDraft && JSON.stringify($state.snapshot(phoneDraft)) !== JSON.stringify(draftSnap)) return;
        phoneDraftDirty = false; phoneDraft = null; selectedId = null;
        return;
      }
    }
    phoneDraftDirty = false;
    if ((!hasUnsaved || (await save())) && !phoneDraftDirty) { phoneDraft = null; selectedId = null; }
  }
</script>

<svelte:window onkeydown={onKey} />

<PageHeader class="wf-editor-header" title={wf?.name ?? 'Workflow'} crumbs={phone ? [] : [{ label: 'Workflows', onclick: () => router.go('workflows/all') }]} {more}>
  {#snippet leading()}
    {#if phone}
      <button type="button" class="icon-btn" aria-label="Back to workflows" title="Back to workflows" onclick={() => router.go('workflows/all')}><Icon name="chevronLeft" size={16} /></button>
    {/if}
  {/snippet}
  {#snippet badge()}{#if hasUnsaved}<Badge variant="outline" label="Unsaved" />{/if}{/snippet}
  {#snippet actions()}
    {#if !phone}
      <button type="button" class="icon-btn" data-icon="clock" data-label="Runs of this workflow" aria-label="Runs of this workflow" title="Runs of this workflow" data-testid="wf-editor-runs" onclick={() => onrunsof?.(workflowId)}><Icon name="clock" size={14} /></button>
      <button type="button" class="icon-btn" data-icon="info" data-label={inspectorOpen ? 'Hide inspector' : 'Show inspector'} aria-pressed={inspectorOpen} aria-label={inspectorOpen ? 'Hide inspector' : 'Show inspector'} title="{inspectorOpen ? 'Hide' : 'Show'} inspector (⌥⌘B)" onclick={() => (inspectorOpen = !inspectorOpen)}><Icon name="info" size={14} /></button>
      <button type="button" class="btn" data-icon="plus" data-label="Add step…" aria-haspopup="menu" disabled={!wf} onclick={stepMenu}><Icon name="plus" size={12} /> Step</button>
      <button type="button" class="btn" data-icon="check" data-label={saving ? 'Saving…' : 'Save'} disabled={!wf || saving} onclick={() => void save()}>{saving ? 'Saving…' : 'Save'}</button>
    {/if}
    <button type="button" class="btn primary" disabled={!wf} onclick={() => (starting = true)}><Icon name="play" size={12} /> Run…</button>
  {/snippet}
</PageHeader>
<PageBody fill padded={false}>
  {#if elsewhere.offered}
    {@const newer = elsewhere.offered}
    <Notice title="Changed elsewhere" testid="wf-newer" action={hasUnsaved ? { label: 'Compare', onclick: () => (conflictTheirs = newer) } : { label: 'Show it', onclick: () => void elsewhere.follow() }}>Version {newer.version} of this workflow was saved from another window or device.{hasUnsaved ? ' Your unsaved edits are still here.' : ''}</Notice>
  {/if}
  {#if !wf}
    <LoadState what="the workflow" variant="page" loading={!loadError} error={loadError} onretry={() => void load()} />
  {:else}
    <div class="ed">
      {#if phone}
        <div class="ed-main ed-outline">
          <EditorProblemsBar {problems} {onlyWarnings} bind:showProblems onfocusnode={openSheet} />
          <EditorRunBar view={runView} version={wf.version ?? 1} onopenrun={(id) => openRun(id)} />
          <PhoneOutline {graph} {triggers} {defaultProvider} onopen={openSheet} />
        </div>
      {:else}
        <div class="ed-main">
          <EditorProblemsBar {problems} {onlyWarnings} bind:showProblems onfocusnode={focusProblem} onfocusedge={focusEdgeProblem} />
          <EditorRunBar view={runView} version={wf.version ?? 1} onopenrun={(id) => openRun(id)} />
          {#if triggersError}
            <div class="ed-trig-err">
              <LoadState what="triggers" variant="compact" error={triggersError} empty onretry={() => void reloadTriggers()} />
            </div>
          {/if}
          <EditorCanvas {graph} {selectedId} {selectedEdgeId} {invalid} {triggers} {types} {defaultProvider}
            {canUndo} {canRedo} onundo={undoGraph} onredo={redoGraph} {focusRequest}
            onaddstep={addStep} oninsertonedge={insertOnEdge}
            onselect={(id) => { selectedId = id; if (id) { panel = null; inspectorOpen = true; } }}
            onedgeselect={(id) => { selectedEdgeId = id; if (id) { panel = null; inspectorOpen = true; } }}
            onconnect={connect} ondeletenode={deleteNode} onduplicatenode={duplicateNode} ondeleteedge={deleteEdge}
            dbConnections={pickers.dbConnections.rows(wf.workspace_id) ?? undefined}
            overlay={runView.overlay} onopenrunstep={(nodeId) => runView.runId && openRun(runView.runId, nodeId)} />
        </div>
      {/if}
      <DetailPane
        module="workflows"
        pane="inspector"
        title={inspectorTitle}
        open={phone ? !!selectedId || !!panel : inspectorOpen}
        onclose={() => (phone ? void cancelSheet() : (inspectorOpen = false))}
        ontoggle={phone ? undefined : () => (inspectorOpen = !inspectorOpen)}
        testid={phone && selectedId ? 'wf-step-sheet' : 'wf-inspector'}
      >
        {#snippet views()}
          <Tabs label="Inspector" tabs={[{ id: 'main', label: selected ? 'Step' : selectedEdge ? 'Connection' : 'Workflow' }, ...PANELS]} value={panel ?? 'main'} onchange={(id) => (id === 'main' ? (panel = null) : showPanel(id))} idBase="wf-insp" />
        {/snippet}
        {#snippet action()}
          {#if phone && selectedId}
            <button type="button" class="btn small primary" onclick={() => void doneSheet()} disabled={saving || hasRawError}>{saving ? 'Saving…' : 'Done'}</button>
          {/if}
        {/snippet}
        <div class="ed-side">
          {#if panel === 'triggers'}
            <TriggersPanel {workflowId} workflowName={wf.name} bind:triggers ondraftdirty={(d) => (triggerDraftDirty = d)} />
          {:else if panel === 'instructions'}
            <EditorInstructionsPanel bind:instructions />
          {:else if panel === 'versions'}
            <EditorVersionsPanel {versions} error={versionsError} moreError={versionsMoreError} more={versionsMore} loadingMore={versionsLoadingMore} current={wf.version}
              {saving} onretry={() => void openVersions()} onolder={() => void loadOlderVersions()} oncompare={(v) => (compareVersion = v)} onrestore={(v) => void restore(v)} />
          {:else if activeStep}
            {#if phone}
              <EditorProblemsBar {problems} {onlyWarnings} showProblems={true} />
            {/if}
            {#key activeStep.id}
              <StepInspector node={activeStep} {graph} {types} wsId={wf.workspace_id} {pickers} {defaultProvider} workflowName={wf.name} onedit={edit} onzoom={(field, label) => (zoom = { field, label })} onduplicate={(id) => void duplicateNode(id)} ondelete={deleteNode} rawDraft={rawDrafts[activeStep.id] ?? null} onrawchange={(d) => setRawDraft(activeStep.id, d)} />
            {/key}
          {:else if selectedEdge}
            {#key selectedEdge.id}
              <EdgeInspector edge={selectedEdge} {graph} onedit={editEdge} ondelete={deleteEdge} />
            {/key}
          {:else}
            <h2 class="ed-h">{wf.name}</h2>
            {#if wf.description}<p class="ed-desc">{wf.description}</p>{/if}
            <p class="node-hint">{plural(graph.nodes.length, 'step')} · version {wf.version ?? 1}{triggers.length ? ` · ${plural(triggers.length, 'trigger')}` : ''}</p>
            <p class="ed-desc" data-testid="wf-editor-defaults">{defaultsLine(defaultProvider)}</p>
            {#if wf.instructions}<p class="ed-desc ed-clip">{wf.instructions}</p>{/if}
            <p class="node-hint">Select a step to change it, or press Tab to reach the steps and Enter to open one. Triggers say when it runs on its own; Instructions apply to every agent step.</p>
          {/if}
        </div>
      </DetailPane>
    </div>
  {/if}
</PageBody>

{#if zoom && activeStep}
  <Modal title={`${zoom.label} · ${activeStep.name}`} width={900} onclose={() => (zoom = null)}>
    <textarea dir="auto" class="ed-instr" rows="28" aria-label={zoom.label} value={zoomText}
      oninput={(e) => { const v = e.currentTarget.value, f = zoom!.field; let val: unknown = v;
        // A JSON field stores the parsed value; half-typed JSON never replaces an object/array (loop steps).
        if (zoom!.label.includes('JSON') && v.trim()) { const r = safeJsonParseResult<unknown>(v); if (r.ok) val = r.value; else if (zoomValue && typeof zoomValue === 'object') return; }
        edit((n) => (n.params = withParam(n.params, f, val))); }}></textarea>
  </Modal>
{/if}

{#if (compareVersion !== null || conflictTheirs !== null) && wf}
  <VersionCompareModal
    {workflowId}
    version={conflictTheirs?.version ?? compareVersion ?? (wf.version ?? 1)}
    currentVersion={wf.version ?? 1}
    currentGraph={graph}
    currentInstructions={instructions}
    currentOnRestart={wf.on_restart}
    theirs={conflictTheirs}
    onrestore={(v) => void restore(v)}
    onclose={() => { compareVersion = null; conflictTheirs = null; }}
  />
{/if}

{#if starting && wf}
  <StartRunModal workflow={{ ...wf, graph }} beforeRun={async () => !hasUnsaved || (await save())} onclose={() => (starting = false)} />
{/if}

<style>
  .ed { display: flex; flex: 1; min-block-size: 0; block-size: 100%; font-variant-numeric: tabular-nums; }
  .ed-main { position: relative; display: flex; flex-direction: column; flex: 1; min-inline-size: 0; }
  .ed-side { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-5); }
  .ed-outline { overflow-y: auto; }
  .ed-h, :global(.wf-editor-header .ph-title) { margin: 0; font-size: var(--fs-xl); font-weight: 600; }
  .ed-desc { margin: 0; font-size: var(--fs-s); color: var(--text); }
  .ed-clip { display: -webkit-box; -webkit-line-clamp: 4; line-clamp: 4; -webkit-box-orient: vertical; overflow: hidden; color: var(--text-dim); }
  .ed-instr { inline-size: 100%; font: inherit; font-size: var(--fs-m); padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); resize: vertical; }
  .ed-trig-err { padding: 4px var(--sp-4); border-block-end: 1px solid var(--border); background: var(--surface); }
  .node-hint { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
</style>
