<script lang="ts">
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { plural } from '../../lib/plural';
  // Read-only ERD / relationship diagram for the active connection.
  //
  //  ┌── sidebar ──┐┌──────────── canvas ────────────┐
  //  │ db select   ││  auto-laid-out table cards with │
  //  │ table picker││  columns (PK/FK marked) + FK    │
  //  │  (subset)   ││  relationship edges; pan + zoom │
  //  └─────────────┘└─────────────────────────────────┘
  //
  // Reuses the JOIN-canvas card/edge model (geometry constants + horizontal
  // bezier edges) but is purely presentational — no editing, no SQL. A full
  // schema can be huge, so the user picks which tables to show; the backend
  // caps how many it introspects. Engines without FK metadata (Redis/Mongo)
  // render table cards with a "no relationships" hint.
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../../lib/components/Icon.svelte';
  import { escapeHtml } from '../../lib/html';
  import { downloadBlob } from '../../lib/downloadBlob';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { database } from '../../lib/stores/database.svelte';
  import type { DbSchemaGraph, DbGraphTable } from '../../lib/api/types';
  import { diagramLayout, readLayout } from './metadata-inspection';
  import { toasts } from '../../lib/toast.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  let removed = $state.raw<string[]>([]);
  function layoutKey() {
    return 'otto.db.diagram.' + JSON.stringify([auth.me?.id,ws.currentId,database.selectedConnId,selectedDb]);
  }
  function saveLayout() {
    if (!graph) return;
    try {
      localStorage.setItem(layoutKey(), JSON.stringify(diagramLayout(graph,positions)));
      removed = [];
      toasts.info('Diagram layout saved on this device');
    } catch { toasts.error('Couldn’t save layout', 'Check local storage space.'); }
  }
  import { buildDiagramSvg } from './diagram-export';

  // ── Card geometry (shared with QueryBuilder so the look matches) ───────────
  const CARD_W = 234;
  const HEADER_H = 30;
  const ROW_H = 21;
  const BODY_PAD = 5;
  const COL_GAP = 70; // horizontal gap between auto-laid-out columns of cards
  const ROW_GAP = 40; // vertical gap between cards in a layout column

  // How many tables to show on the canvas at once by default (a sane cap so a
  // 200-table schema doesn't render as an unreadable wall of cards).
  const DEFAULT_SHOWN = 12;

  // ── State ──────────────────────────────────────────────────────────────────
  let databases = $state.raw<{ name: string; path: string }[]>([]);
  let selectedDb = $state<string>(''); // db path (NodePath id, e.g. `db:shop`)
  // Raw: the graph is only ever replaced wholesale — a deep proxy made every
  // edge/column read on the drag path go through the proxy traps.
  let graph = $state.raw<DbSchemaGraph | null>(null);
  let loading = $state(false);
  /** Cause of the last failed graph load — inline with Retry, never the
   *  "No schema selected" empty state. */
  let graphError = $state<string | null>(null);
  let tableSearch = $state('');
  // Which table ids are shown on the canvas (the selected subset).
  const shown = new SvelteSet<string>();
  // Per-table card positions in content coordinates, keyed by table id (`$state.raw` — replaced wholesale).
  let positions = $state.raw<Map<string, { x: number; y: number }>>(new Map());
  let hoveredTableId = $state<string | null>(null);
  let activeTableId = $state<string | null>(null);

  // Pan/zoom of the whole canvas (a CSS transform on the content layer).
  let zoom = $state(1);
  let panX = $state(0);
  let panY = $state(0);
  let viewportEl = $state<HTMLDivElement | null>(null);
  // The table picker is the diagram's Detail pane: opened on first load only while it fits
  // beside the stage, else a sheet from the toolbar's "Tables" button (⌥⌘B toggles it).
  let pickerOpen = $state(false), pickerSheet = $state(false), pickerAuto = true;
  $effect(() => void (graph && pickerAuto && ((pickerAuto = false), (pickerOpen = !pickerSheet))));

  // Drag state — either panning the canvas or moving one card.
  let panning = $state(false);
  let panStart = { x: 0, y: 0, px: 0, py: 0 };
  let dragId = $state<string | null>(null);
  let dragOff = { x: 0, y: 0 };
  // ── Load databases for the active connection ───────────────────────────────
  $effect(() => {
    void database.selectedConnId;
    void database.schemaRoot;
    void loadDatabases();
  });
  // Monotonic sequence guarding the two async loaders: a connection/schema
  // switch mid-flight must not let the SLOWER (stale) response land on top of
  // the newer one.
  let loadSeq = 0;
  async function loadDatabases(): Promise<void> {
    const mySeq = ++loadSeq;
    const dbs = await database.listBuilderDatabases();
    if (mySeq !== loadSeq) return; // superseded by a newer load
    databases = dbs;
    if (!dbs.some((d) => d.path === selectedDb)) selectedDb = dbs[0]?.path ?? '';
    // ALWAYS (re)load the graph: an engine with no db list still has a default
    // schema to draw (this used to dead-end on "No schema selected"), and the
    // same db path on a different connection is a different schema.
    await loadGraph();
  }
  function dbName(path: string): string {
    return databases.find((d) => d.path === path)?.name ?? '';
  }
  const schemaLabel = $derived(databases.find((d) => d.path === selectedDb)?.name || '(default)');
  /** The schema: the pane's menu-button picker (redesign.md "HeaderChrome"), not a native select. */
  function pickSchema(e: MouseEvent): void {
    ctxMenu.show(e, databases.map((d) => ({ label: d.name || '(default)', checked: d.path === selectedDb, action: () => { if (d.path === selectedDb) return; selectedDb = d.path; void onDbChange(); } })), { filter: databases.length > 8, filterPlaceholder: 'Find a schema' });
  }
  async function onDbChange(): Promise<void> {
    await loadGraph();
  }
  async function loadGraph(): Promise<void> {
    if (!selectedDb && databases.length && databases[0].path) selectedDb = databases[0].path;
    const mySeq = ++loadSeq;
    loading = true;
    graph = null;
    removed = [];
    graphError = null;
    try {
      let g: DbSchemaGraph | null;
      try {
        g = await database.fetchSchemaGraph(dbName(selectedDb) || selectedDb);
      } catch (e) {
        if (mySeq === loadSeq) graphError = loadErrorText(e);
        return;
      }
      if (mySeq !== loadSeq) return; // a newer load owns the view now
      graph = g;
      // Default selection: tables that participate in a relationship first
      // (the interesting ones), then fill up to DEFAULT_SHOWN by name order.
      if (g) {
        const related = new Set<string>();
        const byKey = new Map(g.tables.map((t) => [tableKey(t.schema, t.name), t.id]));
        for (const e of g.edges) {
          const tid = byKey.get(tableKey(e.to_schema, e.to_table));
          const fromId = byKey.get(tableKey(g.schema, e.from_table));
          if (fromId) related.add(fromId);
          if (tid) related.add(tid);
        }
        const pick = new Set<string>();
        for (const t of g.tables) {
          if (related.has(t.id) && pick.size < DEFAULT_SHOWN) pick.add(t.id);
        }
        for (const t of g.tables) {
          if (pick.size >= DEFAULT_SHOWN) break;
          pick.add(t.id);
        }
        shown.clear();
        for (const id of pick) shown.add(id);
        relayout();
        try {
          const saved = readLayout(g,localStorage.getItem(layoutKey()));
          removed = saved.removed;
          if (saved.positions.size) {
            shown.clear();
            for (const id of saved.positions.keys()) shown.add(id);
            positions = saved.positions;
          }
        } catch { /* Private browsing can deny storage. */ }
        resetView();
      }
    } finally {
      if (mySeq === loadSeq) loading = false;
    }
  }
  function tableKey(schema: string, name: string): string {
    return `${schema}\u0000${name}`.toLowerCase();
  }
  // ── Table picker ──────────────────────────────────────────────────────────
  const filteredTables = $derived.by(() => {
    const list = graph?.tables ?? [];
    const q = tableSearch.trim().toLowerCase();
    if (!q) return list;
    return list.filter((t) => t.name.toLowerCase().includes(q));
  });
  function toggleTable(id: string): void {
    if (shown.has(id)) shown.delete(id);
    else shown.add(id);
    relayout();
  }
  function showAll(): void {
    shown.clear();
    for (const t of graph?.tables ?? []) shown.add(t.id);
    relayout();
  }
  function showNone(): void {
    shown.clear();
  }
  function showRelatedOnly(): void {
    if (!graph) return;
    const byKey = new Map(graph.tables.map((t) => [tableKey(t.schema, t.name), t.id]));
    shown.clear();
    for (const e of graph.edges) {
      const fromId = byKey.get(tableKey(graph.schema, e.from_table));
      const toId = byKey.get(tableKey(e.to_schema, e.to_table));
      if (fromId) shown.add(fromId);
      if (toId) shown.add(toId);
    }
    relayout();
  }
  // ── Auto layout — a simple column-packed grid of the shown cards ───────────
  function cardHeight(t: DbGraphTable): number {
    return HEADER_H + BODY_PAD * 2 + t.columns.length * ROW_H;
  }
  function relayout(): void {
    if (!graph) return;
    const cards = graph.tables.filter((t) => shown.has(t.id));
    if (!cards.length) {
      positions = new Map();
      return;
    }
    // Pack into N columns sized to keep the canvas roughly square-ish.
    const cols = Math.max(1, Math.ceil(Math.sqrt(cards.length)));
    const colHeights = new Array<number>(cols).fill(28);
    const next = new Map<string, { x: number; y: number }>();
    cards.forEach((t, i) => {
      const c = i % cols;
      const x = 28 + c * (CARD_W + COL_GAP);
      const y = colHeights[c];
      next.set(t.id, { x, y });
      colHeights[c] = y + cardHeight(t) + ROW_GAP;
    });
    positions = next;
  }
  // ── Content size (grows to fit the farthest card) ──────────────────────────
  const shownTables = $derived.by(() => (graph?.tables ?? []).filter((t) => shown.has(t.id)));
  const contentSize = $derived.by(() => {
    let w = 600;
    let h = 400;
    for (const t of shownTables) {
      const p = positions.get(t.id);
      if (!p) continue;
      w = Math.max(w, p.x + CARD_W + 80);
      h = Math.max(h, p.y + cardHeight(t) + 80);
    }
    return { w, h };
  });
  // ── Edge geometry (only edges between two shown cards) ─────────────────────
  // Pre-built O(1) column-index lookup per table (replaces linear findIndex per edge).
  const colIndexMap = $derived.by(() => {
    const map = new Map<string, Map<string, number>>();
    for (const t of graph?.tables ?? []) {
      const cols = new Map<string, number>();
      t.columns.forEach((c, idx) => cols.set(c.name, idx));
      map.set(t.id, cols);
    }
    return map;
  });
  function colIndex(t: DbGraphTable, col: string): number {
    return colIndexMap.get(t.id)?.get(col) ?? 0;
  }
  function anchorY(t: DbGraphTable, p: { x: number; y: number }, col: string): number {
    return p.y + HEADER_H + BODY_PAD + colIndex(t, col) * ROW_H + ROW_H / 2;
  }
  function sideFacing(p: { x: number }, otherCenterX: number): 'l' | 'r' {
    return otherCenterX < p.x + CARD_W / 2 ? 'l' : 'r';
  }
  function handleX(p: { x: number }, side: 'l' | 'r'): number {
    return side === 'l' ? p.x : p.x + CARD_W;
  }
  function bezier(x1: number, y1: number, s1: 'l' | 'r', x2: number, y2: number, s2: 'l' | 'r'): string {
    const k = Math.max(40, Math.abs(x2 - x1) / 2);
    const c1x = s1 === 'r' ? x1 + k : x1 - k;
    const c2x = s2 === 'r' ? x2 + k : x2 - k;
    return `M ${x1} ${y1} C ${c1x} ${y1}, ${c2x} ${y2}, ${x2} ${y2}`;
  }
  // Edges resolved to their two cards ONCE per graph (the table lookup used to
  // be rebuilt, and every edge re-resolved, on every drag frame).
  type ResolvedEdge = { id: string; from: DbGraphTable; to: DbGraphTable; fromCol: string; toCol: string; label: string };
  const resolvedEdges = $derived.by<ResolvedEdge[]>(() => {
    const g = graph;
    if (!g) return [];
    const byKey = new Map(g.tables.map((t) => [tableKey(t.schema, t.name), t]));
    const out: ResolvedEdge[] = [];
    g.edges.forEach((e, i) => {
      const from = byKey.get(tableKey(g.schema, e.from_table));
      const to = byKey.get(tableKey(e.to_schema, e.to_table));
      if (!from || !to) return;
      out.push({
        id: `${e.name}_${i}`,
        from,
        to,
        fromCol: e.from_columns[0] ?? '',
        toCol: e.to_columns[0] ?? '',
        label: `${e.from_table}.${e.from_columns.join(',')} → ${e.to_table}.${e.to_columns.join(',')}`,
      });
    });
    return out;
  });
  // Path cache keyed by edge id: a drag replaces only the dragged card's
  // position object, so every edge whose two endpoint objects are unchanged
  // reuses its path — only the edges incident to the moving card recompute.
  // (Plain Map, not state: it is a memo inside the derivation below.)
  let pathMemo = new Map<string, { pa: object; pb: object; d: string }>();
  const edgePaths = $derived.by(() => {
    const next = new Map<string, { pa: object; pb: object; d: string }>();
    const out: { id: string; fromId: string; toId: string; d: string; label: string }[] = [];
    for (const e of resolvedEdges) {
      if (!shown.has(e.from.id) || !shown.has(e.to.id)) continue;
      const pa = positions.get(e.from.id);
      const pb = positions.get(e.to.id);
      if (!pa || !pb) continue;
      let hit = pathMemo.get(e.id);
      if (!hit || hit.pa !== pa || hit.pb !== pb) {
        const sa = sideFacing(pa, pb.x + CARD_W / 2);
        const sb = sideFacing(pb, pa.x + CARD_W / 2);
        const d = bezier(handleX(pa, sa), anchorY(e.from, pa, e.fromCol), sa, handleX(pb, sb), anchorY(e.to, pb, e.toCol), sb);
        hit = { pa, pb, d };
      }
      next.set(e.id, hit);
      out.push({ id: e.id, fromId: e.from.id, toId: e.to.id, d: hit.d, label: e.label });
    }
    pathMemo = next;
    return out;
  });
  // ── Pan / zoom / fit / center / export SVG ────────────────────────────────
  function resetView(): void {
    zoom = 1;
    panX = 0;
    panY = 0;
  }
  function fitToScreen(): void {
    if (!viewportEl || shownTables.length === 0) {
      resetView();
      return;
    }
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (const t of shownTables) {
      const p = positions.get(t.id);
      if (!p) continue;
      minX = Math.min(minX, p.x);
      minY = Math.min(minY, p.y);
      maxX = Math.max(maxX, p.x + CARD_W);
      maxY = Math.max(maxY, p.y + cardHeight(t));
    }
    if (!Number.isFinite(minX)) return;
    const pad = 28;
    const vw = Math.max(100, viewportEl.clientWidth - pad * 2);
    const vh = Math.max(100, viewportEl.clientHeight - pad * 2);
    const bw = Math.max(1, maxX - minX);
    const bh = Math.max(1, maxY - minY);
    const nextZoom = Math.min(1.5, Math.max(0.25, +Math.min(vw / bw, vh / bh).toFixed(3)));
    zoom = nextZoom;
    panX = Math.round(pad + (vw - bw * nextZoom) / 2 - minX * nextZoom);
    panY = Math.round(pad + (vh - bh * nextZoom) / 2 - minY * nextZoom);
    viewportEl.scrollTo({ left: 0, top: 0 });
  }
  function centerOnTable(t: DbGraphTable): void {
    if (!shown.has(t.id)) {
      shown.add(t.id);
      relayout();
    }
    const p = positions.get(t.id);
    if (!p || !viewportEl) return;
    const cx = p.x + CARD_W / 2;
    const cy = p.y + cardHeight(t) / 2;
    panX = Math.round(viewportEl.clientWidth / 2 - cx * zoom);
    panY = Math.round(viewportEl.clientHeight / 2 - cy * zoom);
    viewportEl.scrollTo({ left: 0, top: 0 });
    hoveredTableId = t.id;
    activeTableId = t.id;
  }
  const activeRels = $derived.by(() => {
    const focus = hoveredTableId ?? activeTableId;
    const matching = focus
      ? resolvedEdges.filter((e) => e.from.id === focus || e.to.id === focus)
      : resolvedEdges.filter((e) => shown.has(e.from.id) && shown.has(e.to.id));
    return matching.slice(0, 40).map((e) => ({
      edge: e,
      jumpTo: focus && e.to.id === focus ? e.from : e.to,
    }));
  });
  function exportSvg(): void {
    if (!graph || shownTables.length === 0) return;
    const cs = getComputedStyle(document.documentElement);
    const svg = buildDiagramSvg({
      tables: shownTables,
      positions,
      edges: edgePaths,
      minCardW: CARD_W,
      headerH: HEADER_H,
      rowH: ROW_H,
      bodyPad: BODY_PAD,
      contentW: contentSize.w,
      contentH: contentSize.h,
      colors: {
        bg: cs.getPropertyValue('--bg').trim() || 'white',
        surface: cs.getPropertyValue('--surface').trim() || 'white',
        surface2: cs.getPropertyValue('--surface-2').trim() || 'lightgray',
        border: cs.getPropertyValue('--border').trim() || 'gray',
        text: cs.getPropertyValue('--text').trim() || 'black',
        dim: cs.getPropertyValue('--text-dim').trim() || 'gray',
        accent: cs.getPropertyValue('--accent').trim() || 'blue',
      },
    });
    downloadBlob(
      new Blob([svg], { type: 'image/svg+xml' }),
      `${(schemaLabel || 'diagram').replace(/[^a-zA-Z0-9._-]/g, '_')}.svg`,
    );
  }
  function zoomBy(factor: number): void {
    zoom = Math.min(2, Math.max(0.25, +(zoom * factor).toFixed(3)));
  }
  function onWheel(ev: WheelEvent): void {
    if (!ev.ctrlKey && !ev.metaKey) return; // plain scroll = native scroll
    ev.preventDefault();
    zoomBy(ev.deltaY < 0 ? 1.1 : 0.9);
  }
  function onPointerDown(ev: PointerEvent): void {
    // Background drag = pan (cards stop propagation in their own handler).
    if (ev.button !== 0) return;
    panning = true;
    panStart = { x: ev.clientX, y: ev.clientY, px: panX, py: panY };
    viewportEl?.setPointerCapture?.(ev.pointerId);
  }
  // Card drags apply at most once per frame: pointermove fires at 60–120 Hz and
  // each applied move re-positions the card and its incident edges.
  let dragFrame = 0;
  let dragPoint: { clientX: number; clientY: number } | null = null;
  function applyDrag(): void {
    dragFrame = 0;
    const id = dragId;
    const pt = dragPoint;
    dragPoint = null;
    if (!id || !pt) return;
    const np = clientToContent(pt);
    const next = new Map(positions);
    next.set(id, { x: Math.max(0, np.x - dragOff.x), y: Math.max(0, np.y - dragOff.y) });
    positions = next;
  }
  function onPointerMove(ev: PointerEvent): void {
    if (dragId) {
      dragPoint = { clientX: ev.clientX, clientY: ev.clientY };
      if (!dragFrame) dragFrame = requestAnimationFrame(applyDrag);
    } else if (panning) {
      panX = panStart.px + (ev.clientX - panStart.x);
      panY = panStart.py + (ev.clientY - panStart.y);
    }
  }
  function onPointerUp(): void {
    // Land the last queued move before the drag ends.
    if (dragFrame) {
      cancelAnimationFrame(dragFrame);
      applyDrag();
    }
    panning = false;
    dragId = null;
  }
  $effect(() => () => {
    if (dragFrame) cancelAnimationFrame(dragFrame);
  });
  // Convert client coords → content (pre-transform) coordinates.
  function clientToContent(ev: { clientX: number; clientY: number }): { x: number; y: number } {
    const rect = viewportEl?.getBoundingClientRect();
    if (!rect) return { x: 0, y: 0 };
    return {
      x: (ev.clientX - rect.left - panX) / zoom,
      y: (ev.clientY - rect.top - panY) / zoom,
    };
  }
  function startCardDrag(ev: PointerEvent, id: string): void {
    if (ev.button !== 0) return;
    const p = positions.get(id);
    if (!p) return;
    const pt = clientToContent(ev);
    dragId = id;
    dragOff = { x: pt.x - p.x, y: pt.y - p.y };
    viewportEl?.setPointerCapture?.(ev.pointerId);
    ev.stopPropagation();
  }
  // Open a table in the Structure tab (read-only deep dive).
  function openStructure(t: DbGraphTable): void {
    void database.openObject({ id: t.id, label: t.name, kind: t.kind, has_children: true });
  }
</script>
{#snippet pickerFoot()}
  {#if graph}<span>{shown.size} / {graph.tables.length} shown{#if graph.truncated} · capped{/if}</span>{/if}
{/snippet}
<div class="diagram">
  <div class="stage">
    <div class="toolbar">
      <div class="zoom">
        <button class="zb" onclick={() => zoomBy(0.9)} title="Zoom out" aria-label="Zoom out">−</button>
        <span class="zlvl mono">{Math.round(zoom * 100)}%</span>
        <button class="zb" onclick={() => zoomBy(1.1)} title="Zoom in" aria-label="Zoom in">+</button>
        <button class="zb" onclick={fitToScreen} title="Fit diagram to screen" aria-label="Fit to screen"><Icon name="maximize" size={12} /></button>
        <button class="zb" onclick={resetView} title="Reset 100% zoom" aria-label="Reset zoom"><Icon name="refresh" size={12} /></button>
        <button class="zb" onclick={relayout} title="Re-layout cards" aria-label="Re-layout"><Icon name="grid" size={12} /></button>
        <button class="zb" onclick={saveLayout} disabled={!shownTables.length || loading} title="Save layout on this device" aria-label="Save layout"><Icon name="file" size={12} /></button>
        <button class="zb" onclick={exportSvg} disabled={shownTables.length === 0} title="Export SVG" aria-label="Export SVG"><Icon name="download" size={12} /></button>
      </div>
      <span class="grow"></span>
      <button class="btn small ghost" aria-pressed={pickerOpen} onclick={() => (pickerOpen = !pickerOpen)} title="Pick the tables shown (⌥⌘B)" data-testid="erd-tables-toggle"><Icon name="grid" size={12} /> Tables</button>
      {#if graph && !graph.relationships}
        <span class="rel-hint" title="This engine doesn’t expose foreign-key relationships">
          <Icon name="info" size={12} /> No relationships
        </span>
      {:else if graph}
        <span class="rel-hint mono" title="Foreign-key edges drawn">{plural(edgePaths.length, 'relationship')}</span>
      {/if}
    </div>
    {#if removed.length}
      <details class="trunc-banner"><summary>{removed.length} saved relationships no longer reported</summary>
        {#each removed as relation,i (i)}<p>{relation}</p>{/each}
      </details>
    {/if}
    {#if graph?.truncated}
      <div class="trunc-banner" use:announceShown={`Schema capped — showing the first ${graph.tables.length} tables.`}>
        <Icon name="info" size={12} />
        <span>
          Schema capped — showing the first {graph.tables.length} tables the server introspected;
          the schema has more. Foreign-key edges to tables beyond the cap are <strong>not drawn</strong>.
        </span>
      </div>
    {/if}
    {#if loading}
      <div class="center"><Skeleton rows={4} height={64} label="the diagram" /></div>
    {:else if graphError}
      <div class="center"><LoadState what="the diagram" error={graphError} empty onretry={() => void loadGraph()} /></div>
    {:else if !graph}
      <div class="center"><EmptyState icon="link" title="No schema selected" body="Pick a schema to draw its tables and relationships." /></div>
    {:else if shown.size === 0}
      <div class="center"><EmptyState icon="grid" title="No tables shown" body="Pick tables in the Tables pane to add them to the diagram." /></div>
    {:else}
      <div
        role="group"
        aria-label="Schema diagram — drag to pan, scroll to zoom"
        class="viewport"
        class:panning
        bind:this={viewportEl}
        onpointerdown={onPointerDown}
        onpointermove={onPointerMove}
        onpointerup={onPointerUp}
        onpointercancel={onPointerUp}
        onwheel={onWheel}
      >
        <div
          class="content"
          style="width:{contentSize.w}px; height:{contentSize.h}px; transform: translate({panX}px, {panY}px) scale({zoom}); transform-origin: 0 0;"
        >
          <svg class="edges" width={contentSize.w} height={contentSize.h} aria-hidden="true">
            <defs>
              <marker id="erd-arrow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
                <path d="M0 0 L10 5 L0 10 z" fill="var(--accent)" />
              </marker>
            </defs>
            {#each edgePaths as p (p.id)}
              {@const connected = hoveredTableId !== null && (p.fromId === hoveredTableId || p.toId === hoveredTableId)}
              {@const dimmed = hoveredTableId !== null && !connected}
              <path class="edge" class:connected class:dimmed d={p.d} marker-end="url(#erd-arrow)"><title>{p.label}</title></path>
            {/each}
          </svg>
          {#each shownTables as t (t.id)}
            {@const p = positions.get(t.id)}
            {#if p}
              <div
                role="group"
                aria-label="Table {t.name}"
                class="node"
                class:hovered={hoveredTableId === t.id}
                style="left:{p.x}px; top:{p.y}px; width:{CARD_W}px"
                onpointerenter={() => (hoveredTableId = t.id)}
                onpointerleave={() => { if (hoveredTableId === t.id) hoveredTableId = null; }}
              >
                <!-- Pointer-only move handle; Structure button is keyboard-reachable too. -->
                <div class="node-head" role="presentation" onpointerdown={(e) => startCardDrag(e, t.id)} ondblclick={() => openStructure(t)} title="Drag to move · double-click for Structure">
                  <Icon name={t.kind === 'view' ? 'eye' : 'grid'} size={12} />
                  <span class="node-title" title={t.name}>{t.name}</span>
                  {#if t.kind === 'view'}<span class="kind-tag">view</span>{/if}
                  <button
                    type="button"
                    class="node-open"
                    onpointerdown={(e) => e.stopPropagation()}
                    onclick={() => openStructure(t)}
                    aria-label="Open Structure for {t.name}"
                    title="Open Structure"
                  >
                    <Icon name="external" size={12} />
                  </button>
                </div>
                <div class="node-body">
                  {#each t.columns as c (c.name)}
                    <div class="col-row" style="height:{ROW_H}px">
                      <span class="col-marker">
                        {#if c.primary_key}<span class="keymark pk" title="Primary key">PK</span>
                        {:else if c.foreign_key}<span class="keymark fk" title="Foreign key">FK</span>{/if}
                      </span>
                      <span class="col-name" class:pk={c.primary_key} class:fk={c.foreign_key} title={c.name}>{c.name}</span>
                      <span class="col-ty" class:nul={c.nullable} title={c.data_type}>{c.data_type}</span>
                    </div>
                  {/each}
                  {#if !t.columns.length}
                    <div class="col-row empty muted">no columns</div>
                  {/if}
                </div>
              </div>
            {/if}
          {/each}
        </div>
      </div>
    {/if}
  </div>
  <DetailPane module="database" pane="erd" title="Tables" open={pickerOpen} onclose={() => (pickerOpen = false)} ontoggle={() => (pickerOpen = !pickerOpen)}
    bind:sheet={pickerSheet} minContent={360} footer={graph ? pickerFoot : undefined} testid="erd-picker">
    <div class="picker">
      <div class="picker-top">
        <button type="button" class="btn small ghost db-select" aria-haspopup="menu" aria-label="Schema: {schemaLabel}" title="Pick the schema" onclick={pickSchema}>{schemaLabel}<Icon name="chevronDown" size={12} /></button>
      </div>
      {#if graph}
        <div class="picker-tools">
          <div class="side-search"><Icon name="search" size={14} /><input dir="auto" aria-label="Filter tables" placeholder="Filter tables…" bind:value={tableSearch} /></div>
          <div class="quick">
            <button class="link" onclick={showRelatedOnly} title="Show only tables with relationships">Related</button>
            <button class="link" onclick={showAll}>All</button>
            <button class="link" onclick={showNone}>None</button>
          </div>
        </div>
        <div class="tlist">
          {#each filteredTables as t (t.id)}
            <div class="side-row trow" class:on={shown.has(t.id)}>
              <input type="checkbox" aria-label="Show {t.name}" checked={shown.has(t.id)} onchange={() => toggleTable(t.id)} />
              <button
                type="button"
                class="tfocus"
                onclick={() => centerOnTable(t)}
                title="Center on {t.name}"
              >
                <Icon name={t.kind === 'view' ? 'eye' : 'grid'} size={12} />
                <span class="tname">{t.name}</span>
                <span class="tmeta">{t.columns.length}</span>
              </button>
            </div>
          {/each}
          {#if !filteredTables.length}
            <p class="muted small">No tables match.</p>
          {/if}
        </div>
        {#if activeRels.length > 0}
          <div class="rels-pane" aria-label="Table relationships">
            <div class="rels-head">Relationships ({activeRels.length})</div>
            <div class="rels-list">
              {#each activeRels as item (item.edge.id)}
                <button type="button" class="rel-btn" onclick={() => centerOnTable(item.jumpTo)} title="Jump to {item.jumpTo.name}">
                  <span class="rel-lbl mono">{item.edge.label}</span>
                  <Icon name="chevronRight" size={12} />
                </button>
              {/each}
            </div>
          </div>
        {/if}
      {/if}
    </div>
  </DetailPane>
</div>
<style>
  .diagram {
    display: flex;
    height: 100%;
    min-height: 0;
  }
  /* ── The table picker (the diagram's Detail pane) ── */
  .picker {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .picker-top {
    display: flex;
    padding: 8px 10px 0;
  }
  .db-select {
    align-self: flex-start;
    max-inline-size: 100%;
  }
  .picker-tools {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
  }
  .quick {
    display: flex;
    gap: 10px;
  }
  .link {
    border: none;
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-xs);
    cursor: pointer;
    padding: 0;
  }
  .link:hover {
    text-decoration: underline;
  }
  .tlist {
    flex: 1;
    overflow: auto;
    padding: 4px 6px;
    min-height: 0;
  }
  /* A checklist row on the shared .side-row look: shown = full text colour. */
  .trow {
    gap: 6px;
    min-block-size: 30px;
    padding-inline: 8px 6px;
    cursor: pointer;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .trow.on {
    color: var(--text);
  }
  .trow input {
    margin: 0;
  }
  .tname {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tmeta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  /* ── Stage ── */
  .stage {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    position: relative;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 34px;
    padding: 0 10px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .zoom {
    display: flex;
    align-items: center;
    gap: 2px;
  }
  .zb {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 24px;
    height: 22px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text-dim);
    cursor: pointer;
  }
  .zb:hover {
    color: var(--text);
    border-color: var(--accent);
  }
  .zlvl {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    min-width: 34px;
    text-align: center;
  }
  .grow {
    flex: 1;
  }
  .rel-hint {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  /* Loud, persistent cap warning — the tiny "· capped" footnote was invisible
     and users read a truncated diagram as the whole schema. */
  .trunc-banner { max-height: 25dvh; overflow-y: auto;
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 6px 12px;
    border-bottom: 1px solid color-mix(in srgb, var(--warning) 40%, var(--border));
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-s);
    line-height: 1.45;
  }
  .trunc-banner :global(svg) {
    flex-shrink: 0;
    margin-top: 2px;
  }
  .center {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  /* ── Canvas ── */
  .viewport {
    flex: 1;
    position: relative;
    overflow: auto;
    background:
      radial-gradient(circle, color-mix(in srgb, var(--text-dim) 22%, transparent) 1px, transparent 1px);
    background-size: 18px 18px;
    background-color: var(--bg);
    cursor: grab;
    touch-action: none;
    min-height: 0;
  }
  .viewport.panning {
    cursor: grabbing;
    user-select: none;
  }
  .content {
    position: relative;
  }
  .edges {
    position: absolute;
    top: 0;
    left: 0; /* ui-guards: allow — SVG edges share the cards' physical px coordinates */
    pointer-events: none;
    z-index: 1;
  }
  .edge {
    fill: none;
    stroke: var(--accent);
    stroke-width: 1.6;
    opacity: 0.75;
    pointer-events: stroke;
    transition: opacity var(--dur-fast) ease-out, stroke-width var(--dur-fast) ease-out;
  }
  .edge.connected,
  .edge:hover {
    stroke-width: 2.6;
    opacity: 1;
  }
  .edge.dimmed {
    opacity: 0.16;
  }
  .node.hovered {
    border-color: var(--accent-line-strong);
  }
  .node-open {
    display: grid;
    place-items: center;
    inline-size: 20px;
    block-size: 20px;
    padding: 0;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    flex-shrink: 0;
  }
  .node-open:hover {
    background: var(--hover);
    color: var(--text);
  }
  .tfocus {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    border: 0;
    padding: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .node { position: absolute; z-index: 2; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); box-shadow: var(--glass-shadow); overflow: hidden; }
  .node-head { display: flex; align-items: center; gap: 6px; height: 30px; padding: 0 8px; background: var(--surface-2); border-bottom: 1px solid var(--border); cursor: grab; color: var(--accent-text); }
  .node-head:active { cursor: grabbing; }
  .node-title { flex: 1; font-size: var(--fs-s); font-weight: 600; color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .kind-tag { font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: .06em; color: var(--text-dim); border: 1px solid var(--border); border-radius: var(--radius-s); padding: 0 4px; }
  .node-body { padding: 4px 0; }
  .col-row { display: flex; align-items: center; gap: 6px; padding: 0 8px; font-size: var(--fs-s); }
  .col-row.empty { height: auto; padding: 4px 8px; font-style: italic; }
  .col-marker { width: 24px; flex: 0 0 24px; display: inline-flex; }
  .keymark { font-size: var(--fs-xs); font-weight: 600; line-height: 1; padding: 2px; border-radius: var(--radius-s); }
  .keymark.pk { background: var(--accent-soft-strong); color: var(--accent-text); }
  .keymark.fk { background: color-mix(in srgb, var(--text-dim) 20%, transparent); color: var(--text-dim); }
  .col-name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); }
  .col-name.pk { font-weight: 600; }
  .col-name.fk { color: var(--accent-text); }
  .col-ty { color: var(--text-dim); font-size: var(--fs-xs); max-width: 80px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .col-ty.nul { opacity: 0.75; }
  .muted { color: var(--text-dim); }
  .small { font-size: var(--fs-xs); }
  .mono { font-family: var(--font-mono); }
  .rels-pane { border-top: 1px solid var(--border); padding: 8px 10px; display: flex; flex-direction: column; gap: 4px; max-height: 180px; }
  .rels-head { font-size: var(--fs-s); font-weight: 600; color: var(--text-dim); }
  .rels-list { display: flex; flex-direction: column; gap: 2px; overflow: auto; }
  .rel-btn { display: flex; align-items: center; gap: 4px; border: 0; background: transparent; color: var(--text); font-size: var(--fs-s); padding: 4px; border-radius: var(--radius-s); cursor: pointer; text-align: start; }
  .rel-btn:hover { background: var(--hover); }
  .rel-lbl { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
