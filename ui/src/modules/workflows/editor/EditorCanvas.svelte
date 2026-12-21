<script lang="ts">
  // The editor's canvas (ux.md §9.1–9.2): the graph drawn top to bottom by
  // autoLayout on every render — no dragging steps around, no "Tidy" — fitted
  // on open, calm 208 × 56 cards (icon tile, name, one-line summary, an
  // outward mark), vertical edges with yes / no pills & directional arrowheads,
  // hover "+" midpoint insertion, a bottom "Not connected" row, a zoom/undo HUD,
  // and a toggleable minimap for larger graphs.
  import { onDestroy, onMount, tick } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { createRafCoalescer, rafCoalesce } from '../../../lib/rafCoalesce';
  import type { Connection, NodeTypeSpec, WorkflowGraph, WorkflowNode, WorkflowTrigger } from '../../../lib/api/types';
  import { nodeSideEffect } from '../sideEffects';
  import { autoLayout, openZoom, CARD_H, CARD_W } from './autoLayout';
  import { computeForbiddenTargets as calcForbiddenTargets, edgeConditionPill, needsEdgeReview, edgeWorldBounds, isBoxInBounds, isNodeInBounds, panToRevealBox, worldViewportBounds, type WorldBounds } from './canvasViewport';
  import EditorMinimap from './EditorMinimap.svelte';
  import StepFinder from './StepFinder.svelte';
  import { nodeIcon, nodeSummary } from './nodeSummary';

  interface Props {
    graph: WorkflowGraph;
    selectedId: string | null;
    selectedEdgeId: string | null;
    /** Validation messages by node id (the card's "!" says it). */
    invalid?: Record<string, string>;
    triggers?: readonly WorkflowTrigger[];
    types?: readonly NodeTypeSpec[];
    defaultProvider: string;
    onselect: (id: string | null) => void;
    onedgeselect: (id: string | null) => void;
    onconnect: (source: string, target: string) => void;
    ondeletenode: (id: string) => void;
    onduplicatenode?: (id: string) => void;
    ondeleteedge: (id: string) => void;
    /** Quick-add a step (after selected/last, or inserted on an existing edge). */
    onaddstep?: (spec: NodeTypeSpec) => void;
    oninsertonedge?: (edgeId: string, spec: NodeTypeSpec) => void;
    /** Undo / redo state for HUD controls. */
    canUndo?: boolean;
    canRedo?: boolean;
    onundo?: () => void;
    onredo?: () => void;
    /** Auto-pan to a node whenever `seq` increments (e.g. validation problem or Optimize chip). */
    focusRequest?: { id: string; seq: number } | null;
    /** Look only (Optimize's Before | After): no ports, no deleting. */
    readOnly?: boolean;
    /** A word on a card ("new", "changed"), which also outlines it. */
    marks?: Record<string, string>;
    /** The workspace's DB connections, so a production `db_query` gets its outward mark. */
    dbConnections?: readonly Connection[];
  }
  let {
    graph,
    selectedId,
    selectedEdgeId,
    invalid = {},
    triggers = [],
    types = [],
    defaultProvider,
    onselect,
    onedgeselect,
    onconnect,
    ondeletenode,
    onduplicatenode,
    ondeleteedge,
    onaddstep,
    oninsertonedge,
    canUndo = false,
    canRedo = false,
    onundo,
    onredo,
    focusRequest = null,
    readOnly = false,
    marks = {},
    dbConnections,
  }: Props = $props();

  const PAD = 32;
  /** Low enough that Fit shows a long graph whole. */
  const MIN_ZOOM = 0.1;
  const layout = $derived(autoLayout(graph));
  const byId = $derived(new Map(graph.nodes.map((n) => [n.id, n])));
  const ctx = $derived({ nodes: graph.nodes, defaultProvider, triggerKinds: triggers.map((t) => t.kind) });
  const addableTypes = $derived(types.filter((t) => t.kind !== 'manual_trigger'));
  const showMinimapToggle = $derived(graph.nodes.length >= 6);

  let surface = $state<HTMLDivElement | null>(null);
  let viewW = $state(800);
  let viewH = $state(600);
  let zoom = $state(1);
  let tx = $state(PAD);
  let ty = $state(PAD);
  let hoveredEdgeId = $state<string | null>(null);
  let focusedNodeId = $state<string | null>(null);
  let focusedEdgeId = $state<string | null>(null);
  let minimapOpen = $state(false);

  const label = (n: WorkflowNode): string => n.name || n.kind;
  const pill = edgeConditionPill;

  // Deduplicated geometry & summaries (computed once per graph/layout change).
  const renderedEdges = $derived.by(() => {
    const out: {
      id: string;
      source: WorkflowNode | undefined;
      target: WorkflowNode | undefined;
      condition?: string;
      path: string;
      mid: { x: number; y: number };
      bounds: WorldBounds;
      pillText: string;
    }[] = [];
    for (const e of graph.edges) {
      const a = layout.pos[e.source];
      const b = layout.pos[e.target];
      if (!a || !b) continue;
      const x1 = a.x + CARD_W / 2;
      const y1 = a.y + CARD_H;
      const x2 = b.x + CARD_W / 2;
      const y2 = b.y;
      const dy = Math.max(30, Math.abs(y2 - y1) / 2);
      const src = byId.get(e.source);
      const tgt = byId.get(e.target);
      out.push({
        id: e.id,
        source: src,
        target: tgt,
        condition: e.condition ?? undefined,
        path: `M ${x1} ${y1} C ${x1} ${y1 + dy}, ${x2} ${y2 - dy}, ${x2} ${y2}`,
        mid: { x: (a.x + b.x + CARD_W) / 2, y: (a.y + CARD_H + b.y) / 2 },
        bounds: edgeWorldBounds(a, b),
        pillText: e.condition ? pill(src, e.condition) : '',
      });
    }
    return out;
  });

  const renderedNodes = $derived.by(() =>
    graph.nodes
      .map((n) => {
        const p = layout.pos[n.id];
        if (!p) return null;
        return { node: n, pos: p, summary: nodeSummary(n, ctx), sideEffect: nodeSideEffect(n, dbConnections) };
      })
      .filter((x): x is NonNullable<typeof x> => x !== null),
  );

  type Drag = { mode: 'pan'; sx: number; sy: number; ox: number; oy: number } | { mode: 'connect'; from: string; mx: number; my: number; moved: boolean };
  let drag = $state<Drag | null>(null);
  const cullBounds = $derived(worldViewportBounds(tx, ty, zoom, viewW, viewH, 320));
  const dragFromId = $derived(drag?.mode === 'connect' ? drag.from : null);
  const visibleNodes = $derived.by(() =>
    renderedNodes.filter(
      (item) =>
        item.node.id === selectedId ||
        item.node.id === focusedNodeId ||
        item.node.id === dragFromId ||
        isNodeInBounds(item.pos, cullBounds),
    ),
  );
  const visibleEdges = $derived.by(() =>
    renderedEdges.filter(
      (e) =>
        e.id === selectedEdgeId ||
        e.id === focusedEdgeId ||
        e.id === hoveredEdgeId ||
        isBoxInBounds(e.bounds, cullBounds),
    ),
  );

  function syncViewport(): void {
    if (!surface) return;
    viewW = surface.clientWidth || 800;
    viewH = surface.clientHeight || 600;
  }

  /** Initial mount fit: readable zoom via openZoom. */
  function fitInitial(): void {
    if (!surface) return;
    syncViewport();
    // Use less top padding before letting the step picker push the last card
    // off screen. Keep openZoom's readability floor for genuinely long graphs.
    const inset = Math.min(PAD, Math.max(8, Math.floor((viewH - layout.height * 0.6) / 2)));
    zoom = openZoom(layout, viewW, viewH, inset);
    tx = Math.round((viewW - layout.width * zoom) / 2);
    ty = Math.round(Math.max(layout.height * zoom > viewH ? PAD : inset, (viewH - layout.height * zoom) / 2));
  }

  /** Explicit Fit button / `f`: true bounding-box fit of the whole graph. */
  function fitAll(): void {
    if (!surface) return;
    syncViewport();
    const w = Math.max(1, layout.width);
    const h = Math.max(1, layout.height);
    const next = Math.min(1, Math.max(MIN_ZOOM, Math.min((viewW - PAD * 2) / w, (viewH - PAD * 2) / h)));
    zoom = next;
    tx = Math.round((viewW - w * next) / 2);
    ty = Math.round((viewH - h * next) / 2);
  }

  function resetZoom(): void {
    if (!surface) return;
    syncViewport();
    const next = 1;
    const cx = viewW / 2;
    const cy = viewH / 2;
    tx = Math.round(cx - ((cx - tx) * next) / zoom);
    ty = Math.round(cy - ((cy - ty) * next) / zoom);
    zoom = next;
  }

  function centerNode(id: string): void {
    const p = layout.pos[id];
    if (!p || !surface) return;
    syncViewport();
    tx = Math.round(viewW / 2 - (p.x + CARD_W / 2) * zoom);
    ty = Math.round(viewH / 2 - (p.y + CARD_H / 2) * zoom);
  }
  function revealBox(box: WorldBounds): void {
    if (!surface) return;
    syncViewport();
    const next = panToRevealBox(tx, ty, zoom, viewW, viewH, box);
    if (next) {
      tx = next.tx;
      ty = next.ty;
    }
  }
  function onNodeFocus(id: string): void {
    focusedNodeId = id;
    focusedEdgeId = null;
    const p = layout.pos[id];
    if (p) revealBox({ minX: p.x, maxX: p.x + CARD_W, minY: p.y, maxY: p.y + CARD_H });
  }
  function onEdgeFocus(edge: { id: string; mid: { x: number; y: number } }): void {
    focusedEdgeId = edge.id;
    focusedNodeId = null;
    revealBox({ minX: edge.mid.x - 24, maxX: edge.mid.x + 24, minY: edge.mid.y - 24, maxY: edge.mid.y + 24 });
  }

  $effect(() => {
    const req = focusRequest;
    if (!req?.id) return;
    void tick().then(() => centerNode(req.id));
  });

  onMount(() => {
    void tick().then(fitInitial);
    if (!surface || typeof ResizeObserver === 'undefined') return;
    const scheduleSync = createRafCoalescer(syncViewport);
    const ro = new ResizeObserver(scheduleSync);
    ro.observe(surface);
    return () => { scheduleSync.cancel(); ro.disconnect(); };
  });

  function zoomBy(f: number): void {
    if (!surface) return;
    syncViewport();
    const next = Math.min(2, Math.max(MIN_ZOOM, zoom * f));
    const cx = viewW / 2;
    const cy = viewH / 2;
    tx = cx - ((cx - tx) * next) / zoom;
    ty = cy - ((cy - ty) * next) / zoom;
    zoom = next;
  }

  // Coalesce high-rate wheel & pointermove updates to 1/frame.
  let pendingWheel = { dx: 0, dy: 0, ctrl: false, px: 0, py: 0 };
  const wheelFrame = rafCoalesce<void>(() => {
    const w = pendingWheel;
    pendingWheel = { dx: 0, dy: 0, ctrl: false, px: 0, py: 0 };
    if (!w.ctrl) {
      tx -= w.dx;
      ty -= w.dy;
      return;
    }
    const factor = Math.pow(0.996, w.dy);
    const next = Math.min(2, Math.max(MIN_ZOOM, zoom * factor));
    tx = w.px - ((w.px - tx) * next) / zoom;
    ty = w.py - ((w.py - ty) * next) / zoom;
    zoom = next;
  });

  function onWheel(e: WheelEvent): void {
    e.preventDefault();
    const r = surface!.getBoundingClientRect();
    if (e.ctrlKey) {
      pendingWheel.ctrl = true;
      pendingWheel.dy += e.deltaY;
      pendingWheel.px = e.clientX - r.left;
      pendingWheel.py = e.clientY - r.top;
    } else {
      pendingWheel.dx += e.deltaX;
      pendingWheel.dy += e.deltaY;
    }
    wheelFrame.push(undefined);
  }

  let dragRect: DOMRect | null = null;
  let connectForbidden: Set<string> | null = null;
  const toWorld = (cx: number, cy: number): { x: number; y: number } => {
    const r = dragRect ?? surface!.getBoundingClientRect();
    return { x: (cx - r.left - tx) / zoom, y: (cy - r.top - ty) / zoom };
  };
  function computeForbiddenTargets(fromId: string): Set<string> {
    return calcForbiddenTargets(graph.nodes, graph.edges, fromId);
  }
  const dropTarget = $derived.by(() => {
    if (drag?.mode !== 'connect' || !drag.moved) return null;
    const d = drag;
    const hit = graph.nodes.find((n) => {
      const p = layout.pos[n.id];
      return n.id !== d.from && p && d.mx >= p.x && d.mx <= p.x + CARD_W && d.my >= p.y - 12 && d.my <= p.y + CARD_H;
    });
    if (!hit) return null;
    const valid = byId.has(hit.id) && !(connectForbidden?.has(hit.id) ?? true);
    return { id: hit.id, valid };
  });

  const moveFrame = rafCoalesce<{ x: number; y: number }>((pt) => {
    if (drag?.mode === 'pan') {
      tx = drag.ox + pt.x - drag.sx;
      ty = drag.oy + pt.y - drag.sy;
    } else if (drag?.mode === 'connect') {
      const w = toWorld(pt.x, pt.y);
      drag.moved ||= Math.hypot(w.x - drag.mx, w.y - drag.my) > 4 / zoom;
      drag.mx = w.x;
      drag.my = w.y;
    }
  });
  onDestroy(() => {
    wheelFrame.cancel();
    moveFrame.cancel();
  });

  function startPan(e: PointerEvent): void {
    if (e.button !== 0 || e.target !== e.currentTarget) return;
    surface?.focus();
    onselect(null);
    onedgeselect(null);
    dragRect = surface?.getBoundingClientRect() ?? null;
    drag = { mode: 'pan', sx: e.clientX, sy: e.clientY, ox: tx, oy: ty };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function startConnect(e: PointerEvent, id: string): void {
    if (e.button !== 0) return;
    e.stopPropagation();
    dragRect = surface?.getBoundingClientRect() ?? null;
    connectForbidden = computeForbiddenTargets(id);
    const w = toWorld(e.clientX, e.clientY);
    drag = { mode: 'connect', from: id, mx: w.x, my: w.y, moved: false };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function onMove(e: PointerEvent): void {
    if (!drag) return;
    moveFrame.push({ x: e.clientX, y: e.clientY });
  }
  /** Drop the gesture without connecting anything (Escape, pointercancel, lost capture). */
  function cancelDrag(): void {
    moveFrame.cancel();
    drag = null;
    dragRect = null;
    connectForbidden = null;
  }
  function endDrag(): void {
    moveFrame.flush();
    const d = drag;
    const target = dropTarget;
    cancelDrag();
    if (d?.mode !== 'connect' || !d.moved) return;
    connectDragged = true;
    if (target?.valid) onconnect(d.from, target.id);
  }

  let connectDragged = false;
  function connectMenu(e: MouseEvent, n: WorkflowNode): void {
    if (connectDragged) return void (connectDragged = false);
    const targets = graph.nodes.filter((t) => t.id !== n.id && t.kind !== 'manual_trigger');
    const forbidden = computeForbiddenTargets(n.id);
    const items: MenuItem[] = targets.length
      ? targets.map((t) => {
          const linked = graph.edges.some((x) => x.source === n.id && x.target === t.id);
          const loops = !linked && forbidden.has(t.id);
          const title = linked ? 'Already connected' : loops ? `“${label(t)}” runs before “${label(n)}” — connecting it would make a loop` : `Connect “${label(n)}” to “${label(t)}”`;
          return { label: label(t), checked: linked, disabled: linked || loops, title, action: () => onconnect(n.id, t.id) };
        })
      : [{ label: 'No other step to connect to', disabled: true }];
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { filter: items.length > 8, filterPlaceholder: 'Find a step…' });
  }

  function showQuickAddMenu(e: MouseEvent | HTMLElement, edgeId?: string): void {
    if (readOnly || !addableTypes.length) return;
    const handler = edgeId ? (oninsertonedge ? (t: NodeTypeSpec) => oninsertonedge(edgeId, t) : undefined) : onaddstep;
    if (!handler) return;
    const items: MenuItem[] = addableTypes.map((t) => ({
      label: t.label,
      hint: t.category,
      title: t.description,
      action: () => handler(t),
    }));
    if (e instanceof HTMLElement) {
      ctxMenu.showAt(e, items, { filter: true, filterPlaceholder: edgeId ? 'Insert step…' : 'Add a step…' });
    } else {
      ctxMenu.show(e, items, { filter: true, filterPlaceholder: edgeId ? 'Insert step…' : 'Add a step…' });
    }
  }

  function onCanvasContextMenu(e: MouseEvent): void {
    if (readOnly || !onaddstep || !addableTypes.length) return;
    if ((e.target as HTMLElement).closest('.ec-node, .ec-hud, .mm')) return;
    e.preventDefault();
    showQuickAddMenu(e);
  }

  function onCanvasDblClick(e: MouseEvent): void {
    if (readOnly || !onaddstep || !addableTypes.length) return;
    if ((e.target as HTMLElement).closest('.ec-node, .ec-hud, .mm, .ec-edge-add')) return;
    showQuickAddMenu(e);
  }

  function nodeContextMenu(e: MouseEvent, n: WorkflowNode): void {
    if (readOnly || n.kind === 'manual_trigger') return;
    e.preventDefault();
    e.stopPropagation();
    onselect(n.id);
    onedgeselect(null);
    const items: MenuItem[] = [];
    if (onduplicatenode) {
      items.push({ label: 'Duplicate step', icon: 'copy', hint: '⌘D', action: () => onduplicatenode(n.id) });
    }
    // Instant & undoable (⌘Z) — no confirm dialog.
    items.push({ label: 'Delete', icon: 'trash', danger: true, hint: '⌫', action: () => ondeletenode(n.id) }); // ui-guards: allow
    ctxMenu.show(e, items);
  }

  function onCanvasKey(e: KeyboardEvent): void {
    if (!surface || !surface.contains(document.activeElement)) return;
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const tag = (e.target as HTMLElement | null)?.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
    if (e.key === 'Escape') {
      if (drag) return cancelDrag();
      onselect(null);
      onedgeselect(null);
    } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown' || e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      const step = e.shiftKey ? 160 : 48;
      e.preventDefault();
      if (e.key === 'ArrowUp') ty += step;
      else if (e.key === 'ArrowDown') ty -= step;
      else if (e.key === 'ArrowLeft') tx += step;
      else tx -= step;
    } else if (e.key === '+' || e.key === '=') {
      e.preventDefault();
      zoomBy(1.2);
    } else if (e.key === '-') {
      e.preventDefault();
      zoomBy(1 / 1.2);
    } else if (e.key === '0') {
      e.preventDefault();
      resetZoom();
    } else if (e.key.toLowerCase() === 'f') {
      e.preventDefault();
      fitAll();
    } else if (e.key.toLowerCase() === 'a' && !readOnly && onaddstep && surface) {
      e.preventDefault();
      showQuickAddMenu(surface);
    } else if (!readOnly && (e.key === 'Delete' || e.key === 'Backspace')) {
      if (selectedId) {
        if (byId.get(selectedId)?.kind === 'manual_trigger') return;
        e.preventDefault();
        ondeletenode(selectedId);
      } else if (selectedEdgeId) {
        e.preventDefault();
        ondeleteedge(selectedEdgeId);
      }
    }
  }

  function onNodeKey(e: KeyboardEvent, id: string): void {
    if (readOnly) return;
    if (e.key === 'Delete' || e.key === 'Backspace') {
      if (byId.get(id)?.kind === 'manual_trigger') return;
      e.preventDefault();
      e.stopPropagation();
      ondeletenode(id);
    }
  }
  function onEdgeKey(e: KeyboardEvent, id: string): void {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      onselect(null);
      onedgeselect(id);
    } else if (!readOnly && (e.key === 'Delete' || e.key === 'Backspace')) {
      e.preventDefault();
      e.stopPropagation();
      ondeleteedge(id);
    }
  }

  const tempPath = $derived.by(() => {
    if (drag?.mode !== 'connect' || !drag.moved) return '';
    const a = layout.pos[drag.from];
    if (!a) return '';
    const x1 = a.x + CARD_W / 2;
    const y1 = a.y + CARD_H;
    const dy = Math.max(30, Math.abs(drag.my - y1) / 2);
    return `M ${x1} ${y1} C ${x1} ${y1 + dy}, ${drag.mx} ${drag.my - dy}, ${drag.mx} ${drag.my}`;
  });
  const hintId = $props.id();
</script>

<svelte:window onkeydown={onCanvasKey} />
{#if !readOnly && byId.size > 1}
  <StepFinder {layout} {byId} {selectedId} {invalid} onjump={(id) => {
    onedgeselect(null);
    onselect(id);
    void tick().then(() => { zoom = Math.max(zoom, 1); centerNode(id); });
  }} />
{/if}

<div class="ec" class:connecting={drag?.mode === 'connect' && drag.moved} role="application" aria-label="Workflow canvas" tabindex="-1" data-testid="wf-editor-canvas" bind:this={surface}
  onpointerdown={startPan} onpointermove={onMove} onpointerup={endDrag} onpointercancel={cancelDrag} onlostpointercapture={cancelDrag} onwheel={onWheel} oncontextmenu={onCanvasContextMenu} ondblclick={onCanvasDblClick}>
  <!-- Graph coordinates are physical: the world layer stays LTR (card text reads in its own direction). -->
  <div class="ec-world" dir="ltr" style="transform: translate({tx}px, {ty}px) scale({zoom});">
    <svg class="ec-edges" width={layout.width + 400} height={layout.height + 200} aria-hidden="false">
      <defs>
        <marker id="{hintId}-arr" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
          <path d="M 1 2 L 8 5 L 1 8 z" class="ec-arr" />
        </marker>
        <marker id="{hintId}-arr-sel" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
          <path d="M 1 2 L 8 5 L 1 8 z" class="ec-arr sel" />
        </marker>
      </defs>
      {#each visibleEdges as e (e.id)}
        {@const sel = selectedEdgeId === e.id}
        <path class="ec-edge" class:selected={sel} class:cond={!!e.condition} d={e.path}
          marker-end="url(#{hintId}-{sel ? 'arr-sel' : 'arr'})" />
        <path class="ec-hit" d={e.path} role="button" tabindex="0" aria-pressed={sel}
          aria-label="Connection from {e.source ? label(e.source) : e.id} to {e.target ? label(e.target) : e.id}{e.condition ? `, when ${e.condition}` : ''}"
          aria-describedby="{hintId}-edge"
          onfocus={() => onEdgeFocus(e)}
          onblur={() => { if (focusedEdgeId === e.id) focusedEdgeId = null; }}
          onpointerenter={() => (hoveredEdgeId = e.id)}
          onpointerleave={() => { if (hoveredEdgeId === e.id) hoveredEdgeId = null; }}
          onpointerdown={(ev) => { ev.stopPropagation(); onselect(null); onedgeselect(e.id); }} onkeydown={(ev) => onEdgeKey(ev, e.id)} />
        {#if e.condition && e.pillText}
          <g class="ec-pill" class:review={needsEdgeReview(e.condition)} pointer-events="none">
            <title>{e.condition}</title>
            <rect x={e.mid.x - (e.pillText.length * 3.4 + 10)} y={e.mid.y - 9} width={e.pillText.length * 6.8 + 20} height="18" rx="9" />
            <text x={e.mid.x} y={e.mid.y + 4} text-anchor="middle">{e.pillText}</text>
          </g>
        {/if}
      {/each}
      {#if tempPath}<path class="ec-edge temp" d={tempPath} marker-end="url(#{hintId}-arr-sel)" />{/if}
    </svg>

    {#if !readOnly && oninsertonedge && addableTypes.length}
      {#each visibleEdges as e (e.id)}
        {@const visible = hoveredEdgeId === e.id || selectedEdgeId === e.id}
        <button
          type="button"
          class="ec-edge-add"
          class:show={visible}
          style="inset-inline-start: {e.mid.x - 11}px; inset-block-start: {e.mid.y + (e.condition ? 12 : -11)}px;"
          aria-label="Insert a step between {e.source ? label(e.source) : 'source'} and {e.target ? label(e.target) : 'target'}"
          title="Insert a step here"
          onfocus={() => onEdgeFocus(e)}
          onpointerenter={() => (hoveredEdgeId = e.id)}
          onpointerleave={() => { if (hoveredEdgeId === e.id) hoveredEdgeId = null; }}
          onpointerdown={(ev) => ev.stopPropagation()}
          onclick={(ev) => { ev.stopPropagation(); showQuickAddMenu(ev.currentTarget as HTMLElement, e.id); }}
        >
          <Icon name="plus" size={12} />
        </button>
      {/each}
    {/if}

    {#if layout.looseY !== null}
      <span class="ec-loose" style="inset-inline-start: 0; inset-block-start: {layout.looseY - 26}px;">Not connected</span>
    {/if}

    {#each visibleNodes as item (item.node.id)}
      {@const n = item.node}
      {@const p = item.pos}
      {@const se = item.sideEffect}
      {@const bad = invalid[n.id]}
      <div class="ec-node" class:selected={selectedId === n.id} class:invalid={!!bad} class:outward={!!se} class:marked={!!marks[n.id]} class:drop-target={dropTarget?.id === n.id && dropTarget.valid} class:drop-invalid={dropTarget?.id === n.id && !dropTarget.valid}
        style="inset-inline-start: {p.x}px; inset-block-start: {p.y}px;" data-testid="wf-node" data-node-id={n.id} data-kind={n.kind}>
        <button type="button" class="ec-main" aria-pressed={selectedId === n.id} aria-describedby="{hintId}-node"
          aria-label="{label(n)}: {item.summary}{bad ? `. Problem: ${bad}` : ''}{se ? `. Posts outside Otto: ${se.summary}` : ''}"
          onfocus={() => onNodeFocus(n.id)}
          onblur={() => { if (focusedNodeId === n.id) focusedNodeId = null; }}
          onclick={() => { onselect(n.id); onedgeselect(null); }} oncontextmenu={(e) => nodeContextMenu(e, n)} onkeydown={(e) => onNodeKey(e, n.id)}>
          <span class="ec-tile"><Icon name={nodeIcon(n.kind)} size={14} /></span>
          <span class="ec-text" dir="auto">
            <span class="ec-name">{label(n)}</span>
            <span class="ec-sum">{item.summary}</span>
          </span>
        </button>
        {#if bad}<span class="ec-bad" title={bad} aria-hidden="true">!</span>
        {:else if se}<span class="ec-out" title="Posts outside Otto: {se.summary}" aria-hidden="true"><Icon name="external" size={12} /></span>{/if}
        {#if marks[n.id]}<span class="ec-mark">{marks[n.id]}</span>{/if}
        {#if !readOnly}
          <button type="button" class="ec-port" aria-label="Connect {label(n)} to…" title="Drag to a step, or click to pick one"
            onfocus={() => onNodeFocus(n.id)}
            onpointerdown={(e) => startConnect(e, n.id)} onclick={(e) => connectMenu(e, n)}></button>
        {/if}
      </div>
    {/each}
  </div>

  <div class="ec-hud" role="group" aria-label="Canvas controls">
    {#if !readOnly && onundo && onredo}
      <button type="button" aria-label="Undo" title="Undo (⌘Z)" disabled={!canUndo} onclick={onundo}><Icon name="undo" size={12} /></button>
      <button type="button" aria-label="Redo" title="Redo (⇧⌘Z)" disabled={!canRedo} onclick={onredo}><Icon name="stepOver" size={12} /></button>
      <span class="ec-sep" aria-hidden="true"></span>
    {/if}
    <button type="button" aria-label="Zoom out" title="Zoom out (-)" onclick={() => zoomBy(1 / 1.2)}><Icon name="minus" size={12} /></button>
    <button type="button" class="ec-pct" aria-label="Reset zoom to 100%" title="Reset zoom to 100% (0)" onclick={resetZoom}>{Math.round(zoom * 100)}%</button>
    <button type="button" aria-label="Zoom in" title="Zoom in (+)" onclick={() => zoomBy(1.2)}><Icon name="plus" size={12} /></button>
    <button type="button" aria-label="Fit to view" title="Fit to view (F)" onclick={fitAll}><Icon name="maximize" size={12} /></button>
    {#if selectedId}
      <button type="button" aria-label="Center selected step" title="Center selected step" onclick={() => selectedId && centerNode(selectedId)}><Icon name="target" size={12} /></button>
    {/if}
    {#if showMinimapToggle}
      <button type="button" class:on={minimapOpen} aria-pressed={minimapOpen} aria-label="Toggle minimap" title="Toggle minimap" onclick={() => (minimapOpen = !minimapOpen)}><Icon name="layout" size={12} /></button>
    {/if}
  </div>

  {#if showMinimapToggle && minimapOpen}
    <EditorMinimap {graph} {layout} {selectedId} {tx} {ty} {zoom} {viewW} {viewH} onpan={(nx, ny) => { tx = nx; ty = ny; }} />
  {/if}

  <p class="ec-sr" id="{hintId}-node">Delete removes the step. Its port below connects it to another step.</p>
  <p class="ec-sr" id="{hintId}-edge">Enter selects the connection, Delete removes it.</p>
</div>

<style>
  .ec {
    position: relative;
    flex: 1;
    min-block-size: 0;
    min-inline-size: 0;
    overflow: hidden;
    contain: layout style;
    background-color: var(--bg);
    background-image: radial-gradient(circle, var(--separator) 1px, transparent 1px);
    background-size: 20px 20px;
    touch-action: none;
  }
  .ec:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .ec-world { position: absolute; inset-block-start: 0; inset-inline-start: 0; transform-origin: 0 0; }
  .ec-edges { position: absolute; inset-inline-start: 0; inset-block-start: 0; overflow: visible; }
  .ec-arr { fill: var(--border-strong); }
  .ec-arr.sel { fill: var(--accent-text); }
  .ec-edge { fill: none; stroke: var(--border-strong); stroke-width: 1.5; }
  .ec-edge.cond { stroke-dasharray: 5 4; }
  .ec-edge.selected { stroke: var(--accent-text); stroke-width: 2; }
  .ec-edge.temp { stroke: var(--accent-text); stroke-dasharray: 4 4; }
  .ec-hit { fill: none; stroke: transparent; stroke-width: 14; cursor: pointer; pointer-events: stroke; }
  .ec-hit:focus-visible { stroke: var(--accent-text); stroke-width: 4; outline: none; }
  .ec-pill rect { fill: var(--surface); stroke: var(--border); }
  .ec-pill text { font-size: var(--fs-xs); fill: var(--text-dim); }
  .ec-pill.review rect { stroke: var(--warning); }
  .ec-pill.review text { fill: var(--warning); }
  .ec-edge-add {
    position: absolute;
    display: grid;
    place-items: center;
    inline-size: 22px;
    block-size: 22px;
    padding: 0;
    border: 1px solid var(--accent-line);
    border-radius: 50%;
    background: var(--surface);
    color: var(--accent-text);
    box-shadow: var(--shadow-xs);
    cursor: pointer;
    opacity: 0;
    pointer-events: none;
  }
  .ec-edge-add.show,
  .ec-edge-add:focus-visible {
    opacity: 1;
    pointer-events: auto;
  }
  .ec-edge-add:hover { background: var(--accent-soft); }
  .ec-loose { position: absolute; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .ec-node { position: absolute; inline-size: 208px; block-size: 56px; contain: layout style; }
  .ec-main {
    display: flex;
    align-items: center;
    gap: 10px;
    inline-size: 100%;
    block-size: 100%;
    padding: 0 12px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-m);
    background: var(--surface);
    box-shadow: none;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .ec-node.outward .ec-main,
  .ec-node.invalid .ec-main { padding-inline-end: 24px; }
  .ec-main:hover { border-color: var(--border-strong); }
  .ec-node.selected .ec-main { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); }
  .ec-node.drop-target .ec-main { border-color: var(--accent); background: var(--accent-soft); box-shadow: 0 0 0 3px var(--accent-line); }
  .ec-node.drop-invalid .ec-main { border-color: var(--danger); background: var(--danger-soft); box-shadow: 0 0 0 3px color-mix(in srgb, var(--danger) 35%, transparent); }
  .ec-node.invalid .ec-main { border-color: var(--danger); }
  .ec-node.marked .ec-main { border-color: var(--warning); background: var(--warning-soft); }
  .ec-mark {
    position: absolute;
    inset-block-start: -9px;
    inset-inline-end: 8px;
    padding-inline: 6px;
    border-radius: 999px;
    border: 1px solid var(--warning);
    background: var(--surface);
    color: var(--warning);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .ec-main:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  .ec-tile {
    display: grid;
    place-items: center;
    flex: none;
    inline-size: 28px;
    block-size: 28px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .ec-text { display: flex; flex-direction: column; min-inline-size: 0; }
  .ec-name { font-size: var(--fs-m); font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .ec-sum { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .ec-out,
  .ec-bad { position: absolute; inset-block-start: 6px; inset-inline-end: 8px; color: var(--text-dim); pointer-events: auto; }
  .ec-bad { font-weight: 600; font-size: var(--fs-s); color: var(--danger); }
  .ec-port {
    position: absolute;
    overflow: visible;
    inset-block-end: -6px;
    inset-inline-start: calc(50% - 6px);
    inline-size: 12px;
    block-size: 12px;
    padding: 0;
    border: 1.5px solid var(--border-strong);
    border-radius: 50%;
    background: var(--surface);
    cursor: crosshair;
    opacity: 0.45;
  }
  /* A 24 px hit area around the 12 px dot. */
  .ec-port::before { content: ''; position: absolute; inset: -8px; border-radius: 50%; }
  .ec.connecting .ec-port,
  .ec-node:hover .ec-port,
  .ec-node.selected .ec-port,
  .ec-port:focus-visible {
    opacity: 1;
    border-color: var(--accent-text);
  }
  .ec-hud {
    position: absolute;
    inset-block-end: 12px;
    inset-inline-start: 12px;
    z-index: 3;
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 2px 4px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface);
    box-shadow: var(--shadow-xs);
  }
  .ec-hud button {
    display: grid;
    place-items: center;
    inline-size: 28px;
    block-size: 28px;
    border: none;
    border-radius: 50%;
    background: none;
    color: var(--text-dim);
    cursor: pointer;
  }
  .ec-hud button:hover:not(:disabled) { color: var(--text); background: var(--hover); }
  .ec-hud button:disabled { opacity: var(--disabled-opacity); cursor: default; }
  .ec-hud button.on { color: var(--accent-text); background: var(--accent-soft); }
  .ec-hud button.ec-pct { inline-size: auto; min-inline-size: 40px; padding-inline: 6px; border-radius: 999px; font-size: var(--fs-xs); font-variant-numeric: tabular-nums; }
  .ec-sep { inline-size: 1px; block-size: 14px; margin-inline: 2px; background: var(--border); }
  .ec-sr { position: absolute; inline-size: 1px; block-size: 1px; overflow: hidden; clip-path: inset(50%); }
  @media (pointer: coarse) {
    .ec-port { opacity: 1; inline-size: 20px; block-size: 20px; inset-block-end: -10px; inset-inline-start: calc(50% - 10px); }
  }
</style>
