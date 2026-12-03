<script lang="ts">
  // One workflow's editor (ux.md §9; a lazy chunk): the canvas drawn top to
  // bottom and fitted on open, the inspector as the page's Detail pane (its
  // views: Step / Workflow · Triggers · Instructions · Versions; ⓘ or ⌥⌘B
  // closes it; on a phone a full-width sheet over a read-only outline whose
  // Done saves the step and ✕ puts it back), one Save (⌘S, "Unsaved", the
  // version lock) and Run… (the start form). Validation is one line above the canvas.
  import { onDestroy, untrack } from 'svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { api } from '../../../lib/api/client';
  import { listWorkflowVersions, patchWorkflow, restoreWorkflowVersion } from '../../../lib/api/workflows';
  import type { NodeTypeSpec, Workflow, WorkflowEdge, WorkflowGraph, WorkflowNode, WorkflowTrigger, WorkflowValidationIssue, WorkflowVersionSummary } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { guardUnsaved } from '../../../lib/leaveGuard';
  import { loadErrorText } from '../../../lib/loadError';
  import { defaultAgentProvider } from '../../../lib/providers';
  import { router } from '../../../lib/router.svelte';
  import { rel } from '../../../lib/stores/now.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { nextEdgeId } from '../canvasGeometry';
  import TriggersPanel from '../TriggersPanel.svelte';
  import EdgeInspector from '../inspector/EdgeInspector.svelte';
  import StepInspector from '../inspector/StepInspector.svelte';
  import { InspectorOptions } from '../inspector/options.svelte';
  import { withParam } from '../inspector/util';
  import Modal from '../../../lib/components/Modal.svelte';
  import DetailPane from '../../../lib/components/side/DetailPane.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import StartRunModal from '../runs/StartRunModal.svelte';
  import { workflowsUi } from '../workflowsUiState.svelte';
  import { deleteWorkflow, duplicateWorkflow, renameWorkflow } from '../list/workflowActions';
  import { autoLayout } from './autoLayout';
  import EditorCanvas from './EditorCanvas.svelte';
  import { duplicateStepNode, GraphHistory } from './graphHistory';
  import PhoneOutline from './PhoneOutline.svelte';
  import { continueClashes, issueBlocks, missingSkills, stepProvider, wireAfter } from './stepRules';
  import VersionCompareModal from './VersionCompareModal.svelte';
  import { plural } from '../../../lib/plural';

  interface Props {
    workflowId: string;
    /** "Runs of this workflow": the Runs tab, filtered. */
    onrunsof?: (workflowId: string) => void;
    ondeleted?: () => void;
  }
  let { workflowId, onrunsof, ondeleted }: Props = $props();

  let wf = $state<Workflow | null>(null);
  let graph = $state<WorkflowGraph>({ nodes: [], edges: [] });
  let types = $state<NodeTypeSpec[]>([]);
  let triggers = $state<WorkflowTrigger[]>([]);
  let triggersError = $state<string | null>(null);
  let loadError = $state<string | null>(null);
  let dirty = $state(false);
  let editSeq = 0;
  let loadSeq = 0;
  let loadAc: AbortController | null = null;
  let phoneDraft = $state<WorkflowNode | null>(null);
  let phoneDraftDirty = $state(false);
  let phoneWasDirty = false;
  let selectedId = $state<string | null>(null);
  let selectedEdgeId = $state<string | null>(null);
  let issues = $state<WorkflowValidationIssue[]>([]);
  let blockers = $state<{ text: string; nodeId: string | null }[]>([]);
  let showProblems = $state(false);
  let panel = $state<'instructions' | 'triggers' | 'versions' | null>(null);
  let starting = $state(false);
  let saving = $state(false);
  let instructions = $state('');
  let instrMode = $state<'edit' | 'preview'>('edit');
  let instrHtml = $state('');
  let compareVersion = $state<number | null>(null);
  let focusRequest = $state<{ id: string; seq: number } | null>(null);
  let focusSeq = 0;
  let copiedNode = $state<WorkflowNode | null>(null);
  let histVer = $state(0);
  const history = new GraphHistory(50);
  const canUndo = $derived((void histVer, history.canUndo));
  const canRedo = $derived((void histVer, history.canRedo));
  const instrWords = $derived(instructions.trim() ? instructions.trim().split(/\s+/).length : 0);
  $effect(() => {
    if (instrMode !== 'preview') return;
    const text = instructions;
    let alive = true;
    void import('../../../lib/md').then(({ renderMarkdownGfm }) => {
      if (alive) instrHtml = renderMarkdownGfm(text, { breaks: true });
    });
    return () => { alive = false; };
  });
  /** "Open the prompt in a larger editor": one text param of the selected step. */
  let zoom = $state<{ field: string; label: string } | null>(null);
  const pickers = new InspectorOptions();
  const defaultProvider = $derived(defaultAgentProvider());
  const phone = $derived(viewport.isPhone);
  /** Desktop / tablet: the inspector is open (ⓘ, ⌥⌘B, its ✕). */
  let inspectorOpen = $state(true);
  const PANELS = [
    { id: 'triggers', label: 'Triggers' },
    { id: 'instructions', label: 'Instructions' },
    { id: 'versions', label: 'Versions' },
  ] as const;
  type Panel = (typeof PANELS)[number]['id'];
  function showPanel(p: Panel | null): void {
    inspectorOpen = true;
    if (p === 'versions') void openVersions();
    else panel = p;
  }

  async function reloadTriggers(): Promise<void> {
    triggersError = null;
    try {
      triggers = await api.get<WorkflowTrigger[]>(`/workflows/${encodeURIComponent(workflowId)}/triggers`);
    } catch (e) {
      triggersError = loadErrorText(e);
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
  onDestroy(() => {
    loadAc?.abort();
  });
  function apply(w: Workflow): void {
    wf = w;
    graph = structuredClone(w.graph);
    instructions = w.instructions ?? '';
    dirty = false;
    editSeq = 0;
    phoneDraft = null;
    phoneDraftDirty = false;
    issues = [];
    blockers = [];
    history.reset();
    histVer++;
  }
  $effect(() => {
    void workflowId;
    untrack(() => void load());
  });
  const instructionsDirty = $derived(!!wf && instructions !== (wf.instructions ?? ''));
  const hasUnsaved = $derived(dirty || instructionsDirty || phoneDraftDirty);
  $effect(() => guardUnsaved(() => hasUnsaved, { what: wf ? `“${wf.name}”` : 'this workflow' }));

  const selected = $derived(selectedId ? graph.nodes.find((n) => n.id === selectedId) ?? null : null);
  const activeStep = $derived(phone && phoneDraft ? phoneDraft : selected);
  const selectedEdge = $derived(selectedEdgeId ? graph.edges.find((e) => e.id === selectedEdgeId) ?? null : null);
  const zoomText = $derived(zoom && activeStep ? String((activeStep.params as Record<string, unknown> | null)?.[zoom.field] ?? '') : '');
  const invalid = $derived(Object.fromEntries(issues.filter((i) => i.node_id).map((i) => [i.node_id!, i.message])));
  const problems = $derived([
    ...blockers.map((b) => ({ text: b.text, nodeId: b.nodeId, warning: false })),
    ...issues.map((i) => ({ text: i.message, nodeId: i.node_id ?? null, warning: i.class === 'warning' })),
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
    history.pushLazy(() => $state.snapshot(graph), { coalesceKey: `node:${selected.id}` });
    histVer++;
    mutate(selected);
    editSeq++;
    dirty = true;
  }
  function editEdge(mutate: (e: WorkflowEdge) => void): void {
    if (!selectedEdge) return;
    history.pushLazy(() => $state.snapshot(graph), { coalesceKey: `edge:${selectedEdge.id}` });
    histVer++;
    mutate(selectedEdge);
    editSeq++;
    dirty = true;
  }
  function connect(source: string, target: string): void {
    if (source === target || graph.edges.some((e) => e.source === source && e.target === target)) return;
    pushHistory($state.snapshot(graph));
    graph.edges = [...graph.edges, { id: nextEdgeId(graph.edges, source, target), source, target }];
    editSeq++;
    dirty = true;
  }
  function deleteNode(id: string): void {
    const target = graph.nodes.find((n) => n.id === id);
    if (!target || target.kind === 'manual_trigger') return;
    pushHistory($state.snapshot(graph));
    graph.nodes = graph.nodes.filter((n) => n.id !== id);
    graph.edges = graph.edges.filter((e) => e.source !== id && e.target !== id);
    if (selectedId === id) selectedId = null;
    editSeq++;
    dirty = true;
  }
  function duplicateNode(id: string): void {
    const snap = $state.snapshot(graph);
    const res = duplicateStepNode(snap, id);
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
  function pasteCopiedNode(): void {
    if (!copiedNode || copiedNode.kind === 'manual_trigger') return;
    const snap = $state.snapshot(graph);
    const existing = new Set(snap.nodes.map((n) => n.id));
    let id = `${copiedNode.kind}-${Math.random().toString(36).slice(2, 7)}`;
    while (existing.has(id)) id = `${copiedNode.kind}-${Math.random().toString(36).slice(2, 7)}`;
    pushHistory(snap);
    const after = selectedId ?? autoLayout(snap).layers.at(-1)?.at(-1) ?? null;
    const clone: WorkflowNode = { ...structuredClone(copiedNode), id, name: `${copiedNode.name || copiedNode.kind} copy` };
    graph.nodes = [...graph.nodes, clone];
    const edges: { id: string }[] = [...graph.edges];
    graph.edges = wireAfter(graph.edges, after, id, (s, tg) => {
      const eid = nextEdgeId(edges, s, tg);
      edges.push({ id: eid });
      return eid;
    });
    selectedId = id;
    selectedEdgeId = null;
    panel = null;
    inspectorOpen = true;
    editSeq++;
    dirty = true;
  }
  function deleteEdge(id: string): void {
    pushHistory($state.snapshot(graph));
    graph.edges = graph.edges.filter((e) => e.id !== id);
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
    graph.nodes = [...graph.nodes, { id, kind: t.kind, name: t.label, x: 0, y: 0, params: {} }];
    const edges: { id: string }[] = [...graph.edges];
    graph.edges = wireAfter(graph.edges, after, id, (s, tg) => {
      const eid = nextEdgeId(edges, s, tg);
      edges.push({ id: eid });
      return eid;
    });
    selectedId = id;
    selectedEdgeId = null;
    panel = null;
    inspectorOpen = true;
    editSeq++;
    dirty = true;
  }
  /** Insert a step in the middle of an existing edge (preserving its condition on the incoming half). */
  function insertOnEdge(edgeId: string, t: NodeTypeSpec): void {
    const edge = graph.edges.find((e) => e.id === edgeId);
    if (!edge) return;
    pushHistory($state.snapshot(graph));
    const id = `${t.kind}-${Math.random().toString(36).slice(2, 7)}`;
    graph.nodes = [...graph.nodes, { id, kind: t.kind, name: t.label, x: 0, y: 0, params: {} }];
    const rest = graph.edges.filter((e) => e.id !== edgeId);
    const e1: WorkflowEdge = { id: nextEdgeId(rest, edge.source, id), source: edge.source, target: id, ...(edge.condition ? { condition: edge.condition } : {}) };
    const e2: WorkflowEdge = { id: nextEdgeId([...rest, e1], id, edge.target), source: id, target: edge.target };
    graph.edges = [...rest, e1, e2];
    selectedId = id;
    selectedEdgeId = null;
    panel = null;
    inspectorOpen = true;
    editSeq++;
    dirty = true;
  }
  function restoreGraphSnapshot(next: WorkflowGraph | null): void {
    histVer++;
    if (!next) return;
    graph = next;
    if (selectedId && !next.nodes.some((n) => n.id === selectedId)) selectedId = null;
    if (selectedEdgeId && !next.edges.some((e) => e.id === selectedEdgeId)) selectedEdgeId = null;
    editSeq++;
    dirty = true;
  }
  function undoGraph(): void {
    restoreGraphSnapshot(history.undo($state.snapshot(graph)));
  }
  function redoGraph(): void {
    restoreGraphSnapshot(history.redo($state.snapshot(graph)));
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

  /** What blocks a save on this side: continuers that clash, skills not installed. */
  function localBlockers(target: WorkflowGraph = graph): { text: string; nodeId: string | null }[] {
    const out: { text: string; nodeId: string | null }[] = continueClashes(target).map((text) => ({ text, nodeId: null }));
    for (const n of target.nodes) {
      const skills = Array.isArray((n.params as { skills?: unknown } | null)?.skills) ? ((n.params as { skills: string[] }).skills) : [];
      if (!skills.length) continue;
      const p = stepProvider(n, defaultProvider);
      const rows = pickers.skills.rows(p);
      for (const s of missingSkills(skills, rows ? new Set(rows.map((r) => r.name)) : null)) {
        out.push({ text: `${n.name || n.id}: ${s} isn’t installed for ${p}.`, nodeId: n.id });
      }
    }
    return out;
  }
  async function save(overrideGraph?: WorkflowGraph): Promise<boolean> {
    if (!wf || saving) return false;
    const id = wf.id;
    const targetGraph = overrideGraph ?? graph;
    blockers = localBlockers(targetGraph);
    if (blockers.length) {
      showProblems = true;
      toasts.error(phone ? 'Not saved — resolve the problems shown' : 'Not saved — resolve the problems above the canvas');
      return false;
    }
    saving = true;
    // Snapshot graph, instructions, and version BEFORE async validation so concurrent edits/saves cannot bypass the version lock.
    const submitted = overrideGraph ? structuredClone(overrideGraph) : $state.snapshot(graph);
    const seqAtSave = editSeq;
    const expectedVersion = wf.version;
    const submittedInstructions = instructionsDirty ? instructions : undefined;
    try {
      const check = await api.post<{ valid: boolean; issues: WorkflowValidationIssue[] }>(`/workflows/${id}/validate`, { graph: submitted });
      if (workflowId !== id) return false;
      issues = check.issues ?? [];
      // A draft saves with its run issues (DR-028); only a save issue stops it.
      if (issues.some((i) => issueBlocks(i, 'save'))) {
        showProblems = true;
        toasts.error(phone ? 'Not saved — resolve the problems shown' : 'Not saved — resolve the problems above the canvas');
        return false;
      }
      const ok = await workflowsUi.saveGraph(id, submitted, expectedVersion, (w) => { wf = w; }, apply, submittedInstructions);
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
    if (hasOpenModal()) return;
    const key = e.key.toLowerCase();
    if (key === 's') {
      e.preventDefault();
      void save();
      return;
    }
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

  async function saveInstructions(): Promise<void> {
    if (!wf || saving) return;
    const { id, version } = wf;
    const submitted = instructions;
    saving = true;
    try {
      const updated = await patchWorkflow(id, { instructions: submitted, expected_version: version });
      if (workflowId === id) wf = updated;
      toasts.success('Instructions saved');
    } catch (e) { toastError('Couldn’t save the instructions', e); }
    finally { saving = false; }
  }
  let versions = $state<WorkflowVersionSummary[] | null>(null);
  let versionsError = $state<string | null>(null);
  let versionsMoreError = $state<string | null>(null);
  let versionsLoadingMore = $state(false);
  let versionsMore = $state(false);
  const VERSION_PAGE = 30;
  /** Versions, newest first, a page at a time: `before` ("Show older")
   *  appends the page below that version (an exclusive cursor, so a save
   *  made meanwhile never shifts it). */
  async function openVersions(before?: number): Promise<void> {
    panel = 'versions';
    versionsError = null;
    try {
      const page = await listWorkflowVersions(workflowId, { limit: VERSION_PAGE, beforeVersion: before });
      if (before !== undefined) {
        const seen = new Set((versions ?? []).map((x) => x.id));
        versions = [...(versions ?? []), ...page.filter((x) => !seen.has(x.id))];
      } else {
        versions = page;
      }
      versionsMore = page.length === VERSION_PAGE;
    } catch (e) {
      versionsError = loadErrorText(e);
    }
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
    const id = workflowId; // the version the person confirms, whatever opens meanwhile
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
      if (choice.value === 'save' && !(await save())) return;
    } else {
      if (!(await confirmer.ask(`The workflow goes back to version ${v}, saved as a new version. The current one stays in Versions.`, { title: `Restore version ${v}?`, confirmLabel: 'Restore' }))) return;
    }
    try {
      const w = await restoreWorkflowVersion(id, v);
      if (id === workflowId) {
        apply(w);
        void openVersions();
      }
    } catch (e) {
      toastError('Couldn’t restore that version', e);
    }
  }
  async function rename(): Promise<void> {
    const w = wf && (await renameWorkflow(wf));
    if (w && wf) wf = { ...wf, name: w.name, version: w.version ?? wf.version };
  }
  async function duplicate(): Promise<void> {
    const copy = wf && (await duplicateWorkflow(wf.workspace_id, wf));
    if (copy) router.go(`workflows/${copy.id}`);
  }
  // The problems bar is the desktop layout's (the phone outline has none), so
  // a phone's menu leaves Validate out; the inspector's views are everywhere.
  const more = (): MenuItem[] => [
    { label: 'Runs of this workflow', icon: 'clock', action: () => onrunsof?.(workflowId) },
    { label: 'Optimize…', icon: 'zap', action: () => router.go(`workflows/${workflowId}/optimize`) },
    { separator: true },
    ...PANELS.map((p): MenuItem => ({ label: p.label, checked: panel === p.id && (phone || inspectorOpen), action: () => showPanel(p.id) })),
    ...(phone ? [] : [{ separator: true }, { label: 'Validate', action: () => void validate() }] satisfies MenuItem[]),
    { label: 'Rename…', action: () => void rename() },
    { label: 'Duplicate', icon: 'copy', action: () => void duplicate() },
    { separator: true },
    { label: 'Delete workflow…', icon: 'trash', danger: true, action: async () => { if (wf && (await deleteWorkflow(wf))) { dirty = false; phoneDraftDirty = false; ondeleted?.(); } } },
  ];
  async function validate(): Promise<void> {
    blockers = localBlockers();
    try {
      issues = (await api.post<{ valid: boolean; issues: WorkflowValidationIssue[] }>(`/workflows/${workflowId}/validate`, { graph })).issues ?? [];
      if (!problems.length) toasts.success('No problems found');
      else showProblems = true;
    } catch (e) {
      toastError('Couldn’t validate the workflow', e);
    }
  }

  // Phone: the inspector sheet edits an isolated local draft until Done saves it; Cancel restores prior `dirty`.
  function openSheet(id: string): void {
    const node = graph.nodes.find((n) => n.id === id);
    if (!node) return;
    phoneWasDirty = dirty; phoneDraftDirty = false;
    phoneDraft = structuredClone($state.snapshot(node));
    selectedId = id; panel = null;
  }
  function cancelSheet(): void {
    phoneDraft = null; phoneDraftDirty = false; selectedId = null; panel = null; dirty = phoneWasDirty;
    blockers = localBlockers(); issues = []; if (!blockers.length) showProblems = false;
  }
  const inspectorTitle = $derived(
    panel ? PANELS.find((p) => p.id === panel)!.label : activeStep ? activeStep.name || activeStep.kind : selectedEdge ? 'Connection' : (wf?.name ?? 'Workflow'),
  );
  async function doneSheet(): Promise<void> {
    if (phoneDraft) {
      const targetId = workflowId, draftSnap = $state.snapshot(phoneDraft), prevSnap = $state.snapshot(graph);
      const idx = prevSnap.nodes.findIndex((n) => n.id === draftSnap.id);
      if (idx >= 0 && JSON.stringify(prevSnap.nodes[idx]) !== JSON.stringify(draftSnap)) {
        const candidate = structuredClone(prevSnap);
        candidate.nodes[idx] = structuredClone(draftSnap);
        const seqAtSave = editSeq;
        if (!(await save(candidate)) || workflowId !== targetId) return;
        const liveIdx = graph.nodes.findIndex((n) => n.id === draftSnap.id);
        if (liveIdx >= 0) { pushHistory($state.snapshot(graph)); graph.nodes[liveIdx] = draftSnap; editSeq++; }
        if (editSeq === seqAtSave + 1) dirty = false;
        phoneDraftDirty = false; phoneDraft = null; selectedId = null;
        return;
      }
    }
    phoneDraftDirty = false;
    if (!hasUnsaved || (await save())) { phoneDraft = null; selectedId = null; }
  }
</script>

<svelte:window onkeydown={onKey} />

<PageHeader title={wf?.name ?? 'Workflow'} crumbs={phone ? [] : [{ label: 'Workflows', onclick: () => router.go('workflows/all') }]} {more}>
  {#snippet leading()}
    {#if phone}
      <button type="button" class="icon-btn" aria-label="Back to workflows" title="Back to workflows" onclick={() => router.go('workflows/all')}><Icon name="chevronLeft" size={16} /></button>
    {/if}
  {/snippet}
  {#snippet badge()}{#if hasUnsaved}<span class="ed-chip">Unsaved</span>{/if}{/snippet}
  {#snippet actions()}
    {#if !phone}
      <button type="button" class="icon-btn" aria-pressed={inspectorOpen} aria-label={inspectorOpen ? 'Hide inspector' : 'Show inspector'} title="{inspectorOpen ? 'Hide' : 'Show'} inspector (⌥⌘B)" onclick={() => (inspectorOpen = !inspectorOpen)}><Icon name="info" size={14} /></button>
      <button type="button" class="btn" aria-haspopup="menu" disabled={!wf} onclick={stepMenu}><Icon name="plus" size={12} /> Step</button>
      <button type="button" class="btn" disabled={!wf || saving} onclick={() => void save()}>{saving ? 'Saving…' : 'Save'}</button>
    {/if}
    <button type="button" class="btn primary" disabled={!wf} onclick={() => (starting = true)}><Icon name="play" size={12} /> Run…</button>
  {/snippet}
</PageHeader>
<PageBody fill padded={false}>
  {#if !wf}
    <LoadState what="the workflow" variant="page" loading={!loadError} error={loadError} onretry={() => void load()} />
  {:else}
    <div class="ed">
      {#if phone}
        <div class="ed-main ed-outline">
          {#if problems.length}
            <div class="ed-problems" class:warn={onlyWarnings} data-testid="wf-editor-problems">
              <Icon name="warning" size={12} />{plural(problems.length, onlyWarnings ? 'warning' : 'problem')} ·
              <button type="button" class="ed-link" aria-expanded={showProblems} onclick={() => (showProblems = !showProblems)}>{showProblems ? 'Hide' : 'Show'}</button>
              {#if showProblems}
                <ul>
                  {#each problems as p, i (i)}
                    <li class:warn={p.warning}>
                      {#if p.nodeId}
                        <button type="button" class="ed-prob-btn" onclick={() => openSheet(p.nodeId!)}>{p.warning ? 'Warning: ' : ''}{p.text}</button>
                      {:else}
                        {p.warning ? 'Warning: ' : ''}{p.text}
                      {/if}
                    </li>
                  {/each}
                </ul>
              {/if}
            </div>
          {/if}
          <PhoneOutline {graph} {triggers} {defaultProvider} onopen={openSheet} />
        </div>
      {:else}
        <div class="ed-main">
          {#if problems.length}
            <div class="ed-problems" class:warn={onlyWarnings} data-testid="wf-editor-problems">
              <Icon name="warning" size={12} />{plural(problems.length, onlyWarnings ? 'warning' : 'problem')} ·
              <button type="button" class="ed-link" aria-expanded={showProblems} onclick={() => (showProblems = !showProblems)}>{showProblems ? 'Hide' : 'Show'}</button>
              {#if showProblems}
                <ul>
                  {#each problems as p, i (i)}
                    <li class:warn={p.warning}>
                      {#if p.nodeId}
                        <button type="button" class="ed-prob-btn" onclick={() => focusProblem(p.nodeId!)}>{p.warning ? 'Warning: ' : ''}{p.text}</button>
                      {:else}
                        {p.warning ? 'Warning: ' : ''}{p.text}
                      {/if}
                    </li>
                  {/each}
                </ul>
              {/if}
            </div>
          {/if}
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
            onconnect={connect} ondeletenode={deleteNode} onduplicatenode={duplicateNode} ondeleteedge={deleteEdge} />
        </div>
      {/if}
      <DetailPane
        module="workflows"
        pane="inspector"
        title={inspectorTitle}
        open={phone ? !!selectedId || !!panel : inspectorOpen}
        onclose={() => (phone ? cancelSheet() : (inspectorOpen = false))}
        ontoggle={phone ? undefined : () => (inspectorOpen = !inspectorOpen)}
        testid={phone && selectedId ? 'wf-step-sheet' : 'wf-inspector'}
      >
        {#snippet views()}
          <Tabs label="Inspector" tabs={[{ id: 'main', label: selected ? 'Step' : selectedEdge ? 'Connection' : 'Workflow' }, ...PANELS]} value={panel ?? 'main'} onchange={(id) => (id === 'main' ? (panel = null) : showPanel(id))} idBase="wf-insp" />
        {/snippet}
        {#snippet action()}
          {#if phone && selectedId}
            <button type="button" class="btn small primary" onclick={() => void doneSheet()} disabled={saving}>{saving ? 'Saving…' : 'Done'}</button>
          {/if}
        {/snippet}
        <div class="ed-side">
          {#if panel === 'triggers'}
            <TriggersPanel {workflowId} workflowName={wf.name} bind:triggers />
          {:else if panel === 'instructions'}
            <div class="ed-instr-head">
              <p class="node-hint">Every run and every step follows these · {plural(instrWords, 'word')}</p>
              <div class="ed-seg" role="group" aria-label="Instructions view">
                <button type="button" class="ed-seg-b" class:on={instrMode === 'edit'} aria-pressed={instrMode === 'edit'} onclick={() => (instrMode = 'edit')}>Edit</button>
                <button type="button" class="ed-seg-b" class:on={instrMode === 'preview'} aria-pressed={instrMode === 'preview'} onclick={() => (instrMode = 'preview')}>Preview</button>
              </div>
            </div>
            {#if instrMode === 'edit'}
              <textarea dir="auto" class="ed-instr" rows="14" aria-label="Instructions" bind:value={instructions}></textarea>
            {:else}
              <div class="ed-md-prev" dir="auto">
                {#if instructions.trim()}{@html instrHtml}{:else}<span class="node-hint">No instructions yet.</span>{/if}
              </div>
            {/if}
            <button type="button" class="btn small" disabled={saving || instructions === (wf.instructions ?? '')} onclick={() => void saveInstructions()}>{saving ? 'Saving…' : 'Save instructions'}</button>
          {:else if panel === 'versions'}
            <LoadState what="the versions" variant="compact" loading={!versions && !versionsError} error={versionsError} onretry={() => void openVersions()}>
              <ol class="ed-versions">
                {#each versions ?? [] as v (v.id)}
                  <li>
                    <span>Version {v.version}{v.note ? ` · ${v.note}` : ''}<span class="node-hint"> · {rel(v.created_at)}</span></span>
                    {#if v.version !== wf.version}
                      <span class="ed-vacts">
                        <button type="button" class="btn small ghost" onclick={() => (compareVersion = v.version)}>Compare</button>
                        <button type="button" class="btn small ghost" onclick={() => void restore(v.version)}>Restore</button>
                      </span>
                    {/if}
                  </li>
                {/each}
              </ol>
              {#if versionsMoreError}
                <LoadState what="older versions" variant="compact" error={versionsMoreError} onretry={() => void loadOlderVersions()} />
              {/if}
              {#if versionsMore && versions?.length}
                <button type="button" class="btn small ghost" disabled={versionsLoadingMore} onclick={() => void loadOlderVersions()}>
                  {versionsLoadingMore ? 'Loading older…' : 'Show older'}
                </button>
              {/if}
            </LoadState>
          {:else if activeStep}
            {#if phone && problems.length}
              <div class="ed-problems" class:warn={onlyWarnings}>
                <Icon name="warning" size={12} />{plural(problems.length, onlyWarnings ? 'warning' : 'problem')}
                <ul>
                  {#each problems as p, i (i)}
                    <li class:warn={p.warning}>{p.warning ? 'Warning: ' : ''}{p.text}</li>
                  {/each}
                </ul>
              </div>
            {/if}
            {#key activeStep.id}
              <StepInspector node={activeStep} {graph} {types} wsId={wf.workspace_id} {pickers} {defaultProvider} workflowName={wf.name} onedit={edit} onzoom={(field, label) => (zoom = { field, label })} onduplicate={duplicateNode} ondelete={deleteNode} />
            {/key}
          {:else if selectedEdge}
            {#key selectedEdge.id}
              <EdgeInspector edge={selectedEdge} {graph} onedit={editEdge} ondelete={deleteEdge} />
            {/key}
          {:else}
            <h2 class="ed-h">{wf.name}</h2>
            {#if wf.description}<p class="ed-desc">{wf.description}</p>{/if}
            <p class="node-hint">{graph.nodes.length} steps · version {wf.version ?? 1}{triggers.length ? ` · ${triggers.length} ${triggers.length === 1 ? 'trigger' : 'triggers'}` : ''}</p>
            {#if wf.instructions}<p class="ed-desc ed-clip">{wf.instructions}</p>{/if}
            <p class="node-hint">Select a step to change it. Instructions, Triggers and Versions are above.</p>
          {/if}
        </div>
      </DetailPane>
    </div>
  {/if}
</PageBody>

{#if zoom && activeStep}
  <Modal title={`${zoom.label} · ${activeStep.name}`} width={900} onclose={() => (zoom = null)}>
    <textarea dir="auto" class="ed-instr" rows="28" aria-label={zoom.label} value={zoomText}
      oninput={(e) => { const v = e.currentTarget.value; const f = zoom!.field; edit((n) => (n.params = withParam(n.params, f, v))); }}></textarea>
  </Modal>
{/if}

{#if compareVersion !== null && wf}
  <VersionCompareModal
    {workflowId}
    version={compareVersion}
    currentVersion={wf.version ?? 1}
    currentGraph={graph}
    currentInstructions={instructions}
    onrestore={(v) => void restore(v)}
    onclose={() => (compareVersion = null)}
  />
{/if}

{#if starting && wf}
  <StartRunModal workflow={{ ...wf, graph }} beforeRun={async () => !hasUnsaved || (await save())} onclose={() => (starting = false)} />
{/if}

<style>
  .ed { display: flex; flex: 1; min-block-size: 0; block-size: 100%; }
  .ed-main { position: relative; display: flex; flex-direction: column; flex: 1; min-inline-size: 0; }
  .ed-side { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-5); }
  .ed-outline { overflow-y: auto; }
  .ed-problems { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px var(--sp-4); border-block-end: 1px solid var(--border); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-s); }
  .ed-problems.warn { background: var(--warning-soft); color: var(--warning); }
  .ed-problems li.warn { color: var(--text-dim); }
  .ed-problems ul { flex-basis: 100%; margin: 0; padding-inline-start: var(--sp-5); color: var(--text); }
  .ed-link, .ed-prob-btn { border: none; background: none; padding: 0; color: inherit; font: inherit; text-align: start; text-decoration: underline; cursor: pointer; }
  .ed-prob-btn:hover { color: var(--accent-text); }
  .ed-chip { padding: 1px 8px; border: 1px solid var(--border); border-radius: 999px; font-size: var(--fs-xs); color: var(--text-dim); }
  .ed-h { margin: 0; font-size: var(--fs-l); font-weight: 600; }
  .ed-desc { margin: 0; font-size: var(--fs-s); color: var(--text); }
  .ed-clip { display: -webkit-box; -webkit-line-clamp: 4; line-clamp: 4; -webkit-box-orient: vertical; overflow: hidden; color: var(--text-dim); }
  .ed-instr { inline-size: 100%; font: inherit; font-size: var(--fs-m); padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); resize: vertical; }
  .ed-versions { list-style: none; margin: 0; padding: 0; }
  .ed-versions li { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); padding: 6px 0; border-block-end: 1px solid var(--border); font-size: var(--fs-s); }
  .ed-vacts { display: inline-flex; align-items: center; gap: var(--sp-1); flex: none; }
  .ed-trig-err { padding: 4px var(--sp-4); border-block-end: 1px solid var(--border); background: var(--surface); }
  .ed-instr-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); flex-wrap: wrap; }
  .ed-seg { display: inline-flex; border: 1px solid var(--border); border-radius: var(--radius-s); overflow: hidden; }
  .ed-seg-b { padding: 2px 8px; border: 0; background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-xs); cursor: pointer; }
  .ed-seg-b:hover { background: var(--hover); color: var(--text); }
  .ed-seg-b.on { background: var(--accent-soft); color: var(--accent-text); font-weight: 600; }
  .ed-md-prev { min-block-size: 200px; max-block-size: 360px; overflow: auto; padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); font-size: var(--fs-s); line-height: 1.5; }
  .ed-md-prev :global(p) { margin: 0 0 var(--sp-2); }
  .ed-md-prev :global(p:last-child) { margin-block-end: 0; }
  .node-hint { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
</style>
