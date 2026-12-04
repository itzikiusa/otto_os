<script lang="ts">
  // Vault v3 graph — Obsidian-style force-directed view of the whole vault, or
  // (local mode) the depth-N neighborhood of the open note. Layout runs in a
  // Web Worker (graph.worker.ts — Barnes-Hut over typed arrays, positions
  // ping-pong back as transferred double-buffers); this component owns the
  // Canvas2D renderer, camera, picking and the controls panel. Built to stay
  // usable at 100k nodes / 1-2M edges: ONE batched path per edge style,
  // deterministic index-stride edge sampling past a draw budget, viewport
  // culling on nodes AND edges, a uniform spatial grid for hover/click/drag
  // hit tests (never O(n) per mousemove), degree-capped label budget, and a
  // dirty-flag rAF that is only requested when something changed.
  //
  // The payload the server sends is the RAW graph; it is never rendered
  // directly. `project()` sits in between — it applies the focus filters
  // (service / type / tag / anchor+hops) and the optional service rollup, and
  // only its output reaches the renderer and the worker. That keeps every
  // filter toggle a pure in-browser index walk: no refetch, no relayout stall.
  import { vaultGraph, vaultSwitcher, type VaultGraphQuery } from '../../lib/api/vault';
  import type { VaultGraphPayload, VaultSwitchHit } from '../../lib/api/types';
  import { vault } from './vault.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import { DetailOpen } from '../../lib/components/side/detailOpen.svelte';
  import type { GraphWorkerIn, GraphWorkerOut } from './graph.worker';
  import { carrySeed } from './graphSeed';
  import { buildCsrAdjacency, buildGroupColors, EMPTY_GRAPH_PAYLOAD, payloadSig, truncationNote, type TruncationNote } from './graphTruncation';
  import GraphAccessList, { type GraphListItem } from './GraphAccessList.svelte';

  let { local = false, onNewNote }: { local?: boolean; onNewNote?: () => void } = $props();

  // ── Budgets / constants ─────────────────────────────────────────────────
  const EDGE_DRAW_BUDGET = 150_000; // past this: stride-sample edges + fade
  const HOVER_EDGE_BUDGET = 2_000; // cap highlighted hub edges per frame
  const LABEL_BUDGET = 200; // labels per frame (top-degree first)
  const LABEL_SCAN_CAP = 20_000; // max label-order entries scanned per frame
  const GRID_CELL_MIN = 64; // spatial-grid cell in world units (grows to cap cells)
  const CLICK_SLOP = 4; // px of pointer travel that still counts as a click

  // Node flag bits (VaultGraphPayload.flags).
  const F_GHOST = 1; // unresolved wikilink target
  const F_TAG = 2; // tag node
  const F_RESERVED = 4; // reserved file (openable, non-markdown)
  const F_GROUP = 128; // client-only: a rolled-up service/type node

  // ── Raw payload (plain lets — big arrays must NOT become $state proxies) ──
  let rawPaths: string[] = [];
  let rawTitles: string[] = [];
  let rawFlags = new Uint8Array(0);
  let rawTypes = new Uint16Array(0);
  let rawServices = new Uint16Array(0);
  let rawTagOff = new Uint32Array(0);
  let rawTagIds = new Uint16Array(0);
  let rawEdges = new Uint32Array(0);
  let typeLabels: string[] = [];
  let serviceLabels: string[] = [];
  let tagLabels: string[] = [];
  let rawIndex = new Map<string, number>(); // path → raw node index (anchors)
  let rawN = 0;
  let rawE = 0;
  // Raw adjacency (CSR) — rebuilt per payload, walked by the anchor BFS.
  let rawAdjOff: Int32Array<ArrayBufferLike> = new Int32Array(1);
  let rawAdjList: Int32Array<ArrayBufferLike> = new Int32Array(0);
  let rawDeg: Uint32Array<ArrayBufferLike> = new Uint32Array(0);
  let rawCleanEdges = true;

  // ── Projected data (what actually renders) ──────────────────────────────
  let paths: string[] = [];
  let titles: string[] = [];
  let metas: string[] = []; // extra tooltip line (rolled nodes: member counts)
  let flagsArr = new Uint8Array(0);
  let groupsArr = new Uint16Array(0);
  let groupLabels: string[] = [];
  let edgeW: Float32Array | null = null; // per-edge weight (rollup only)
  let maxEdgeW = 1;
  let edges = new Uint32Array(0); // flat [a,b,…] kept for rendering
  let n = 0;
  let E = 0;
  let deg: Uint32Array<ArrayBufferLike> = new Uint32Array(0);
  let radii = new Float32Array(0); // world radius per node
  let adjOff: Int32Array<ArrayBufferLike> = new Int32Array(0); // CSR adjacency: neighbors of i are
  let adjList: Int32Array<ArrayBufferLike> = new Int32Array(0); //   adjList[adjOff[i] .. adjOff[i+1])
  let labelOrder = new Uint32Array(0); // node indices, degree-descending
  let pos: Float32Array<ArrayBuffer> | null = null; // latest tick [x0,y0,…] (worker-owned buffers)
  let matched: Uint8Array | null = null; // title-filter match per node (null = no filter)
  let hoverMark = new Uint8Array(0); // reusable mark buffer for hovered node + neighbors

  // ── UI state ────────────────────────────────────────────────────────────
  let loading = $state(false);
  let errorMsg = $state('');
  let nodeCount = $state(0);
  let edgeCount = $state(0);
  let truncated = $state<TruncationNote | null>(null);
  let alphaLive = $state(0); // last tick's alpha (drives "simulating…")
  let stopped = $state(false);
  let hoverIdx = $state(-1);
  let hoverTip = $state({ x: 0, y: 0, title: '', meta: '' });
  let draggingNode = $state(false); // suppresses the tooltip while dragging
  let dataRev = $state(0); // bumped per adopted payload (re-runs dependent effects)
  // The controls are the Graph view's Detail pane: beside the graph (while it
  // keeps 480 px) they start open; as a sheet over it they open on request.
  const panel = new DetailOpen();

  let rawNodeCount = $state(0); // pre-filter totals, for the "312 / 9,179" readout
  let rawEdgeCount = $state(0);

  // Server-side filters (these DO re-fetch — the server prunes them).
  let filter = $state('');
  let showTags = $state(true);
  let showOrphans = $state(true);
  let showGhosts = $state(true);
  // Reserved scaffolding (index.md / log.md) is navigation, not knowledge —
  // off by default so the graph shows real notes; the toggle brings them back.
  let showReserved = $state(false);
  let depth = $state(2); // local mode only

  // ── Focus filters (client-side — every toggle re-projects, never refetches).
  // AND across axes, OR within an axis; an empty axis means "no constraint".
  let selServices = $state<string[]>([]);
  let selTypes = $state<string[]>([]);
  let selTags = $state<string[]>([]);
  let anchorPaths = $state<string[]>([]); // BFS seeds; survive the axes above
  let hops = $state(1);
  let rollup = $state<'none' | 'service' | 'type'>('none');
  let expandedGroups = $state<string[]>([]); // rolled groups drilled open
  let colorBy = $state<'service' | 'type'>('service');

  // Facet lists for the rail (label + how many raw nodes carry it).
  type Facet = { label: string; count: number };
  let serviceFacets = $state<Facet[]>([]);
  let typeFacets = $state<Facet[]>([]);
  let tagFacets = $state<Facet[]>([]);
  let svcQuery = $state('');
  let tagQuery = $state('');

  // Anchor typeahead.
  let anchorQuery = $state('');
  let anchorHits = $state<VaultSwitchHit[]>([]);

  const hasFocus = $derived(
    selServices.length > 0 ||
      selTypes.length > 0 ||
      selTags.length > 0 ||
      anchorPaths.length > 0 ||
      rollup !== 'none',
  );
  const svcShown = $derived(matchFacets(serviceFacets, svcQuery, selServices));
  const tagShown = $derived(matchFacets(tagFacets, tagQuery, selTags));

  /** Facet list narrowed by its search box; selected entries always stay
   *  visible so a filtered search box can never hide what you turned on. */
  function matchFacets(all: Facet[], q: string, selected: string[]): Facet[] {
    const t = q.trim().toLowerCase();
    if (!t) return all;
    const sel = new Set(selected);
    return all.filter((f) => sel.has(f.label) || f.label.toLowerCase().includes(t));
  }

  // Forces (posted live to the worker).
  let fCenter = $state(0.1);
  let fRepel = $state(1);
  let fLink = $state(1);
  let fDist = $state(60);

  // Display (renderer-only — no re-fetch, no worker).
  let nodeScale = $state(1);
  let linkWidth = $state(1);
  let labelZoom = $state(1.2); // camera k at which labels start fading in

  // ── Canvas / camera (plain — everything renders imperatively) ───────────
  let rootEl: HTMLDivElement;
  let canvasEl: HTMLCanvasElement;
  let ctx: CanvasRenderingContext2D | null = null;
  let cssW = 0;
  let cssH = 0;
  let cam = { x: 0, y: 0, k: 1 }; // screen = (world - cam) * k + center
  let zoomPct = $state(100);
  let matchCount = $state(0);
  function syncZoom(): void { zoomPct = Math.max(1, Math.round(cam.k * 100)); }
  function zoomBy(factor: number): void {
    cam.k = Math.min(20, Math.max(0.02, cam.k * factor));
    syncZoom();
    invalidate();
  }
  function resetZoom100(): void { cam.k = 1; syncZoom(); invalidate(); }
  function resetForces(): void { fCenter = 0.1; fRepel = 1; fLink = 1; fDist = 60; }
  function resetDisplay(): void { nodeScale = 1; linkWidth = 1; labelZoom = 1.2; }
  let dirty = false;
  let raf = 0;
  let painting = false; // the canvas is mounted (between onMount and teardown)
  /** Mark the frame dirty and request ONE paint. Frames are requested only when
   *  something changed — an idle graph schedules no rAF at all (a perpetual
   *  "check dirty" loop woke WebContent 60×/s for nothing). */
  function invalidate(): void {
    dirty = true;
    if (painting && raf === 0) raf = requestAnimationFrame(paint);
  }
  function paint(): void {
    raf = 0;
    if (!dirty) return;
    dirty = false;
    draw();
  }
  let didFit = false; // auto zoom-to-fit once, on the first tick of a payload
  let ticks = 0;

  // Theme colors read from the app's tokens (lib/tokens.css) at mount and on
  // every theme/scheme flip — nothing is drawn before the first read.
  let theme = {
    text: '',
    dim: '',
    accent: '',
    surface: '',
    dark: true,
  };
  let groupColors: string[] = [];

  function readTheme(): void {
    const cs = getComputedStyle(document.documentElement);
    const v = (name: string) => cs.getPropertyValue(name).trim();
    theme = {
      text: v('--text'),
      dim: v('--text-dim'),
      accent: v('--accent'),
      surface: v('--surface'),
      dark: document.documentElement.getAttribute('data-scheme') !== 'light',
    };
    buildColors();
  }

  function buildColors(): void {
    groupColors = buildGroupColors(groupLabels, theme.dark);
  }

  // ── Worker ──────────────────────────────────────────────────────────────
  let worker: Worker | null = null;

  function wpost(msg: GraphWorkerIn, transfer?: Transferable[]): void {
    if (worker) worker.postMessage(msg, transfer ?? []);
  }

  function ensureWorker(): void {
    if (worker) return;
    worker = new Worker(new URL('./graph.worker.ts', import.meta.url), { type: 'module' });
    worker.onmessage = (e: MessageEvent) => {
      const m = e.data as GraphWorkerOut;
      if (m.t !== 'tick' || m.pos.length !== n * 2) return;
      // Swap buffers: keep the fresh one, return the old one to the worker's
      // pool (ping-pong — no per-frame allocation on either side).
      const old = pos;
      pos = m.pos;
      if (old && old.length === m.pos.length) wpost({ t: 'buf', buf: old.buffer }, [old.buffer]);
      alphaLive = m.alpha;
      ticks++;
      // Grid rebuild "when positions settle": every N ticks while hot, and one
      // final rebuild when the sim cools, so hit tests track the layout.
      if (ticks === 1 || ticks % 12 === 0 || m.alpha < 0.004) rebuildGrid();
      if (!didFit) {
        didFit = true;
        fit();
      }
      invalidate();
    };
  }

  // ── Raw payload ingestion ───────────────────────────────────────────────
  /** Adopt a server payload: keep it whole, build the facets, then project. */
  function ingest(p: VaultGraphPayload): void {
    rawPaths = p.paths;
    rawTitles = p.titles;
    rawFlags = Uint8Array.from(p.flags);
    rawTypes = Uint16Array.from(p.types);
    rawServices = Uint16Array.from(p.services);
    rawTagOff = Uint32Array.from(p.tag_off);
    rawTagIds = Uint16Array.from(p.tag_ids);
    rawEdges = Uint32Array.from(p.edges);
    typeLabels = p.type_labels;
    serviceLabels = p.service_labels;
    tagLabels = p.tag_labels;
    rawN = rawPaths.length;
    rawE = rawEdges.length >> 1;
    rawNodeCount = rawN;
    rawEdgeCount = rawE;
    truncated = truncationNote(p);

    rawIndex = new Map();
    for (let i = 0; i < rawN; i++) rawIndex.set(rawPaths[i], i);

    const csr = buildCsrAdjacency(rawN, rawE, rawEdges);
    rawCleanEdges = csr.clean;
    rawDeg = csr.deg;
    rawAdjOff = csr.adjOff;
    rawAdjList = csr.adjList;

    buildFacets();
    // Drop selections and anchors the new payload no longer contains, so a
    // rescan (or a server-side toggle) can't leave the graph filtered to
    // nothing by an invisible ghost selection.
    const svc = new Set(serviceLabels), ty = new Set(typeLabels), tg = new Set(tagLabels);
    selServices = selServices.filter((s) => svc.has(s));
    selTypes = selTypes.filter((s) => ty.has(s));
    selTags = selTags.filter((s) => tg.has(s));
    anchorPaths = anchorPaths.filter((p2) => rawIndex.has(p2));
    project();
  }

  /** Facet label + count over the raw nodes (drives the rail's lists). */
  function buildFacets(): void {
    const count = (ids: Uint16Array, labels: string[]): Facet[] => {
      const c = new Uint32Array(labels.length);
      for (let i = 0; i < ids.length; i++) c[ids[i]]++;
      return labels
        .map((label, i) => ({ label, count: c[i] }))
        .filter((f) => f.count > 0)
        .sort((a, b) => b.count - a.count || a.label.localeCompare(b.label));
    };
    serviceFacets = count(rawServices, serviceLabels);
    typeFacets = count(rawTypes, typeLabels);
    const tc = new Uint32Array(tagLabels.length);
    for (let i = 0; i < rawTagIds.length; i++) tc[rawTagIds[i]]++;
    tagFacets = tagLabels
      .map((label, i) => ({ label, count: tc[i] }))
      .filter((f) => f.count > 0)
      .sort((a, b) => b.count - a.count || a.label.localeCompare(b.label));
  }

  // ── Projection: focus filters + rollup → the rendered graph ─────────────
  function project(): void {
    if (rawN === 0) {
      applyProjection([], [], [], new Uint8Array(0), new Uint32Array(0), null);
      return;
    }
    const svcSel = new Set(selServices);
    const typeSel = new Set(selTypes);
    const tagSel = new Set(selTags);

    // 1. Attribute filters — AND across axes, OR within one.
    let keep = new Uint8Array(rawN);
    for (let i = 0; i < rawN; i++) {
      if (svcSel.size && !svcSel.has(serviceLabels[rawServices[i]])) continue;
      if (typeSel.size && !typeSel.has(typeLabels[rawTypes[i]])) continue;
      if (tagSel.size) {
        let hit = false;
        for (let t = rawTagOff[i]; t < rawTagOff[i + 1] && !hit; t++) {
          if (tagSel.has(tagLabels[rawTagIds[t]])) hit = true;
        }
        if (!hit) continue;
      }
      keep[i] = 1;
    }

    // 2. Anchors + hops — BFS over the ALREADY-FILTERED subgraph, so every
    // edge you can see is a hop you could have walked. Anchors themselves
    // survive the axes above unconditionally.
    if (anchorPaths.length) {
      const seeds: number[] = [];
      for (const p of anchorPaths) {
        const i = rawIndex.get(p);
        if (i !== undefined) seeds.push(i);
      }
      if (seeds.length) {
        const reach = new Uint8Array(rawN);
        let frontier: number[] = [];
        for (const s of seeds) {
          if (!reach[s]) {
            reach[s] = 1;
            frontier.push(s);
          }
        }
        for (let d = 0; d < hops; d++) {
          const next: number[] = [];
          for (const u of frontier) {
            for (let s = rawAdjOff[u]; s < rawAdjOff[u + 1]; s++) {
              const nb = rawAdjList[s];
              if (keep[nb] && !reach[nb]) {
                reach[nb] = 1;
                next.push(nb);
              }
            }
          }
          frontier = next;
          if (!frontier.length) break;
        }
        keep = reach;
      }
    }

    // 3. Node projection. Without rollup every kept node maps 1:1; with it,
    // nodes collapse into one node per service/type unless that group has
    // been drilled open.
    const rolled = rollup !== 'none';
    const open = new Set(expandedGroups);
    const groupOf = (i: number) =>
      rollup === 'type' ? typeLabels[rawTypes[i]] : serviceLabels[rawServices[i]];

    const pPaths: string[] = [];
    const pTitles: string[] = [];
    const pMetas: string[] = [];
    const pFlags: number[] = [];
    const pServiceKeys: string[] = []; // service color key per projected node
    const pTypeKeys: string[] = []; // type color key per projected node
    const pWeight: number[] = []; // members behind a node (1 = a real note)
    const projOf = new Int32Array(rawN).fill(-1);
    const groupNode = new Map<string, number>();
    const internal = new Map<string, number>();

    for (let i = 0; i < rawN; i++) {
      if (!keep[i]) continue;
      const g = rolled ? groupOf(i) : '';
      if (rolled && !open.has(g)) {
        let gi = groupNode.get(g);
        if (gi === undefined) {
          gi = pPaths.length;
          groupNode.set(g, gi);
          pPaths.push(`group:${g}`);
          pTitles.push(g);
          pMetas.push('');
          pFlags.push(F_GROUP);
          pServiceKeys.push(g);
          pTypeKeys.push(g);
          pWeight.push(0);
        }
        pWeight[gi]++;
        projOf[i] = gi;
        continue;
      }
      const svcKey = serviceLabels[rawServices[i]] ?? '';
      const typeKey = typeLabels[rawTypes[i]] ?? '';
      projOf[i] = pPaths.length;
      pPaths.push(rawPaths[i]);
      pTitles.push(rawTitles[i]);
      pMetas.push((colorBy === 'type' ? typeKey : svcKey) || '');
      pFlags.push(rawFlags[i]);
      pServiceKeys.push(svcKey);
      pTypeKeys.push(typeKey);
      pWeight.push(1);
    }

    // 4. Edges. Unfiltered & unrolled graphs reuse rawEdges directly without copying.
    let pEdges: Uint32Array<ArrayBuffer>;
    let pWeights: Float32Array | null = null;
    if (!rolled) {
      if (!svcSel.size && !typeSel.size && !tagSel.size && !anchorPaths.length && rawCleanEdges) {
        pEdges = rawEdges;
      } else {
        const out: number[] = [];
        for (let e = 0; e < rawE; e++) {
          const a = projOf[rawEdges[e * 2]], b = projOf[rawEdges[e * 2 + 1]];
          if (a < 0 || b < 0 || a === b) continue;
          out.push(a, b);
        }
        pEdges = Uint32Array.from(out);
      }
    } else {
      const agg = new Map<number, number>();
      const P = pPaths.length;
      for (let e = 0; e < rawE; e++) {
        const ra = rawEdges[e * 2], rb = rawEdges[e * 2 + 1];
        const a = projOf[ra], b = projOf[rb];
        if (a < 0 || b < 0) continue;
        if (a === b) {
          // Intra-group link: off the canvas, onto the node's tooltip.
          if (pFlags[a] & F_GROUP) internal.set(pPaths[a], (internal.get(pPaths[a]) ?? 0) + 1);
          continue;
        }
        const key = a < b ? a * P + b : b * P + a;
        agg.set(key, (agg.get(key) ?? 0) + 1);
      }
      pEdges = new Uint32Array(agg.size * 2);
      pWeights = new Float32Array(agg.size);
      let w = 0;
      for (const [key, weight] of agg) {
        pEdges[w * 2] = Math.floor(key / P);
        pEdges[w * 2 + 1] = key % P;
        pWeights[w] = weight;
        w++;
      }
      for (let i = 0; i < pPaths.length; i++) {
        if (!(pFlags[i] & F_GROUP)) continue;
        const inner = internal.get(pPaths[i]) ?? 0;
        pMetas[i] =
          `${pWeight[i].toLocaleString()} notes` +
          (inner ? ` · ${inner.toLocaleString()} internal links` : '');
      }
    }

    applyProjection(pPaths, pTitles, pMetas, Uint8Array.from(pFlags), pEdges, pWeights, pServiceKeys, pTypeKeys, pWeight);
  }

  let projServiceKeys: string[] = [];
  let projTypeKeys: string[] = [];
  /** Re-intern color groups locally when `colorBy` flips — no re-projection or worker restart. */
  function applyColors(): void {
    const keys = colorBy === 'type' ? projTypeKeys : projServiceKeys;
    const ix = new Map<string, number>(), labels: string[] = [], g = new Uint16Array(keys.length);
    for (let i = 0; i < keys.length; i++) {
      let id = ix.get(keys[i]);
      if (id === undefined) { id = labels.length; ix.set(keys[i], id); labels.push(keys[i]); }
      g[i] = id;
      if (!(flagsArr[i] & F_GROUP)) metas[i] = keys[i] || '';
    }
    groupsArr = g; groupLabels = labels; buildColors();
    if (hoverIdx >= 0) hoverTip = { ...hoverTip, meta: metas[hoverIdx] ?? '' };
  }

  /** Hand a projected graph to the renderer + layout worker. */
  function applyProjection(
    pPaths: string[], pTitles: string[], pMetas: string[], pFlags: Uint8Array<ArrayBuffer>,
    pEdges: Uint32Array<ArrayBuffer>, pWeights: Float32Array | null,
    pServiceKeys: string[] = [], pTypeKeys: string[] = [], pWeight: number[] = [],
  ): void {
    const carry = carryNext ? carrySeed(paths, pos, pPaths) : null;
    carryNext = false;
    paths = pPaths; titles = pTitles; metas = pMetas; flagsArr = pFlags; edges = pEdges; edgeW = pWeights;
    maxEdgeW = 1;
    if (edgeW) for (let e = 0; e < edgeW.length; e++) if (edgeW[e] > maxEdgeW) maxEdgeW = edgeW[e];
    projServiceKeys = pServiceKeys; projTypeKeys = pTypeKeys;
    applyColors();
    n = paths.length; E = edges.length >> 1; nodeCount = n; edgeCount = E;

    // Degrees + CSR adjacency (reused from raw when unfiltered & unrolled).
    if (edges === rawEdges && rawCleanEdges && n === rawN) {
      deg = rawDeg; adjOff = rawAdjOff; adjList = rawAdjList;
    } else {
      const csr = buildCsrAdjacency(n, E, edges);
      deg = csr.deg; adjOff = csr.adjOff; adjList = csr.adjList;
    }
    radii = new Float32Array(n);
    for (let i = 0; i < n; i++) {
      radii[i] =
        pFlags[i] & F_GROUP
          ? Math.min(30, Math.max(5, 4 + Math.sqrt(pWeight[i] ?? 1) * 1.4))
          : Math.min(12, Math.max(1.5, 1.5 + Math.sqrt(deg[i]) * 0.6));
    }
    if (hoverMark.length < n) hoverMark = new Uint8Array(n);
    else hoverMark.fill(0);
    // Label priority: highest-degree nodes first.
    labelOrder = Uint32Array.from({ length: n }, (_, i) => i);
    labelOrder = labelOrder.sort((a, b) => deg[b] - deg[a]);

    buildColors();
    pos = null;
    gridValid = false;
    didFit = !!carry; // carried layout: keep the user's camera
    ticks = 0;
    setHover(-1);
    stopped = false;
    alphaLive = n > 0 ? 1 : 0;

    if (n === 0) {
      // Nothing to lay out — drop any running worker instead of idling one.
      worker?.terminate();
      worker = null;
    } else {
      ensureWorker();
      // The worker gets its own edge copy TRANSFERRED (we keep `edges` for
      // drawing); groups ride along past the cluster-seeding threshold.
      const we = edges.slice();
      const transfer: Transferable[] = [we.buffer];
      let wg: Uint16Array<ArrayBuffer> | undefined;
      if (n > 30_000) {
        wg = groupsArr.slice();
        transfer.push(wg.buffer);
      }
      if (carry) transfer.push(carry.seed.buffer);
      wpost({ t: 'init', n, edges: we, groups: wg, carry: carry?.seed }, transfer);
      wpost({ t: 'params', center: fCenter, repel: fRepel, link: fLink, dist: fDist });
    }
    dataRev++;
    invalidate();
  }

  // ── Fetch (own data via vaultGraph; only the SERVER-side toggles refetch) ─
  let reqSeq = 0;
  const gen = $derived(
    vault.status?.graph_generation ?? vault.status?.generation ?? vault.status?.last_scan_at ?? null,
  );
  let lastPayloadSig = '';
  let carryNext = false;
  let lastQueryKey = '';
  let lastVaultKey = '';
  let fetched: { vaultKey: string; queryKey: string; gen: string | null; retry: number } | null = null;
  let retryTick = $state(0);
  $effect(() => {
    const v = vault.current, curGen = gen, curRetry = retryTick, wsId = vault.wsId;
    const path = local ? vault.notePath : null;
    const q: VaultGraphQuery = local
      ? { tags: showTags, orphans: showOrphans, ghosts: showGhosts, reserved: showReserved, mode: 'local', path: path ?? undefined, depth }
      : { tags: showTags, orphans: showOrphans, ghosts: showGhosts, reserved: showReserved, mode: 'full' };
    if (!v || !wsId || (local && !path)) {
      reqSeq++; lastPayloadSig = ''; lastVaultKey = ''; lastQueryKey = ''; fetched = null;
      ingest(EMPTY_GRAPH_PAYLOAD); return;
    }
    const vaultKey = `${wsId}:${v.id}`, queryKey = JSON.stringify([wsId, v.id, q]);
    // Skip duplicate initial fetch when `vault.status` arrives (`null -> first non-null`) for the same vault/query.
    if (fetched && fetched.vaultKey === vaultKey && fetched.queryKey === queryKey && fetched.retry === curRetry && fetched.gen === null && curGen !== null) {
      fetched.gen = curGen; return;
    }
    const seq = ++reqSeq;
    fetched = { vaultKey, queryKey, gen: curGen, retry: curRetry };
    if (lastVaultKey && lastVaultKey !== vaultKey) { lastPayloadSig = ''; ingest(EMPTY_GRAPH_PAYLOAD); }
    loading = true;
    errorMsg = '';
    vaultGraph(wsId, v.id, q)
      .then((p) => {
        if (seq !== reqSeq) return;
        const sig = payloadSig(p);
        if (sig === lastPayloadSig && lastVaultKey === vaultKey) return; // same graph: keep layout, pins, camera
        // Same vault + query, different graph = a real change: carry the
        // layout (a vault / mode / toggle switch lays out fresh).
        carryNext = lastPayloadSig !== '' && queryKey === lastQueryKey;
        lastPayloadSig = sig;
        lastQueryKey = queryKey;
        lastVaultKey = vaultKey;
        ingest(p);
      })
      .catch((e: unknown) => {
        if (seq === reqSeq) errorMsg = loadErrorText(e);
      })
      .finally(() => {
        if (seq === reqSeq) loading = false;
      });
  });

  // Focus filters → re-project in place. No refetch: the raw payload already
  // carries every attribute these read.
  // The signature compare stops `ingest`'s own project() from being repeated
  // when it prunes a selection the fresh payload no longer contains.
  let lastSig = '';
  function sigChanged(): boolean {
    const sig = JSON.stringify([
      selServices, selTypes, selTags, anchorPaths, hops, rollup, expandedGroups,
    ]);
    if (sig === lastSig) return false;
    lastSig = sig;
    return true;
  }
  $effect(() => {
    // sigChanged() reads every structural filter — that read registers the deps.
    if (sigChanged()) project();
  });
  // Color-by only re-interns palette indices locally — never restarts the layout.
  $effect(() => {
    void colorBy;
    if (n > 0) {
      applyColors();
      invalidate();
    }
  });

  // Live force params → worker (dataRev keeps a fresh worker in sync too).
  $effect(() => {
    const msg: GraphWorkerIn = { t: 'params', center: fCenter, repel: fRepel, link: fLink, dist: fDist };
    void dataRev;
    wpost(msg);
  });

  // Display sliders only repaint.
  $effect(() => {
    void nodeScale;
    void linkWidth;
    void labelZoom;
    invalidate();
  });

  // Title filter → match mask (dims non-matching); client-side, no re-fetch.
  $effect(() => {
    const f = filter.trim().toLowerCase();
    void dataRev;
    if (!f) {
      matched = null;
      matchCount = 0;
    } else {
      const m = new Uint8Array(n);
      let c = 0;
      for (let i = 0; i < n; i++) if (titles[i].toLowerCase().includes(f)) { m[i] = 1; c++; }
      matched = m;
      matchCount = c;
    }
    invalidate();
  });

  // ── Filter actions ──────────────────────────────────────────────────────
  function toggleIn(list: string[], label: string): string[] {
    return list.includes(label) ? list.filter((x) => x !== label) : [...list, label];
  }
  function toggleGroup(label: string): void {
    expandedGroups = toggleIn(expandedGroups, label);
  }
  function resetFocus(): void {
    selServices = [];
    selTypes = [];
    selTags = [];
    anchorPaths = [];
    expandedGroups = [];
    rollup = 'none';
    hops = 1;
    svcQuery = '';
    tagQuery = '';
    anchorQuery = '';
    anchorHits = [];
  }
  function addAnchor(path: string): void {
    if (!anchorPaths.includes(path)) anchorPaths = [...anchorPaths, path];
    anchorQuery = '';
    anchorHits = [];
  }

  // Anchor typeahead — debounced + aborted server-side fuzzy over title/aliases/path.
  let anchorSeq = 0;
  $effect(() => {
    const q = anchorQuery.trim(), v = vault.current, wsId = vault.wsId;
    void gen;
    if (!q || !v || !wsId) { anchorSeq++; anchorHits = []; return; }
    const seq = ++anchorSeq;
    let aborted = false;
    const timer = setTimeout(() => {
      vaultSwitcher(wsId, v.id, q)
        .then((hits) => { if (!aborted && seq === anchorSeq) anchorHits = hits.slice(0, 8); })
        .catch(() => { if (!aborted && seq === anchorSeq) anchorHits = []; });
    }, 120);
    return () => { aborted = true; clearTimeout(timer); };
  });

  // ── Sticky focus, per vault. Labels (never ids) are stored, so a rescan
  // that renumbers the payload's label tables can't scramble a saved filter.
  const FILTER_KEY = 'otto.vault.graph.filter.v1';
  let restoredFor = -1;
  $effect(() => {
    const v = vault.current;
    if (!v || v.id === restoredFor) return;
    restoredFor = v.id;
    resetFocus();
    try {
      const raw = localStorage.getItem(`${FILTER_KEY}.${v.id}`);
      if (!raw) return;
      const s = JSON.parse(raw) as Partial<{
        services: string[]; types: string[]; tags: string[]; anchors: string[];
        hops: number; rollup: 'none' | 'service' | 'type'; colorBy: 'service' | 'type';
      }>;
      selServices = s.services ?? [];
      selTypes = s.types ?? [];
      selTags = s.tags ?? [];
      anchorPaths = s.anchors ?? [];
      hops = Math.min(3, Math.max(0, s.hops ?? 1));
      rollup = s.rollup ?? 'none';
      colorBy = s.colorBy ?? 'service';
    } catch {
      /* unreadable or older shape — the reset above already left it clean */
    }
  });
  $effect(() => {
    const v = vault.current;
    const body = JSON.stringify({
      services: selServices, types: selTypes, tags: selTags,
      anchors: anchorPaths, hops, rollup, colorBy,
    });
    if (!v || v.id !== restoredFor) return; // don't persist over a pending restore
    try {
      localStorage.setItem(`${FILTER_KEY}.${v.id}`, body);
    } catch {
      /* quota / private mode — sticky filters are a nicety, never a hard fail */
    }
  });

  function toggleSim(): void {
    stopped = !stopped;
    wpost({ t: stopped ? 'stop' : 'resume' });
    if (!stopped) alphaLive = Math.max(alphaLive, 0.1);
  }

  // ── Spatial grid (uniform, counting-sort — rebuilt as positions settle) ──
  let gridValid = false;
  let gridCell = GRID_CELL_MIN;
  let gridCols = 0;
  let gridRows = 0;
  let gridMinX = 0;
  let gridMinY = 0;
  let gridStart = new Int32Array(0);
  let gridCursor = new Int32Array(0);
  let gridItems = new Uint32Array(0);

  function rebuildGrid(): void {
    if (!pos || n === 0) {
      gridValid = false;
      return;
    }
    let minx = Infinity, miny = Infinity, maxx = -Infinity, maxy = -Infinity;
    for (let i = 0; i < n; i++) {
      const x = pos[i * 2], y = pos[i * 2 + 1];
      if (x < minx) minx = x;
      if (x > maxx) maxx = x;
      if (y < miny) miny = y;
      if (y > maxy) maxy = y;
    }
    const side = Math.max(maxx - minx, maxy - miny, 1);
    gridCell = Math.max(GRID_CELL_MIN, side / 256); // cap the cell count at ~256²
    gridMinX = minx;
    gridMinY = miny;
    gridCols = Math.max(1, Math.floor((maxx - minx) / gridCell) + 1);
    gridRows = Math.max(1, Math.floor((maxy - miny) / gridCell) + 1);
    const cells = gridCols * gridRows;
    if (gridStart.length < cells + 1) {
      gridStart = new Int32Array(cells + 1);
      gridCursor = new Int32Array(cells + 1);
    } else {
      gridStart.fill(0, 0, cells + 1);
    }
    if (gridItems.length < n) gridItems = new Uint32Array(n);
    // Counting sort: counts → prefix sums → placement.
    for (let i = 0; i < n; i++) {
      const cx = Math.floor((pos[i * 2] - gridMinX) / gridCell);
      const cy = Math.floor((pos[i * 2 + 1] - gridMinY) / gridCell);
      gridStart[cy * gridCols + cx + 1]++;
    }
    for (let c = 0; c < cells; c++) gridStart[c + 1] += gridStart[c];
    gridCursor.set(gridStart.subarray(0, cells + 1));
    for (let i = 0; i < n; i++) {
      const cx = Math.floor((pos[i * 2] - gridMinX) / gridCell);
      const cy = Math.floor((pos[i * 2 + 1] - gridMinY) / gridCell);
      gridItems[gridCursor[cy * gridCols + cx]++] = i;
    }
    gridValid = true;
  }

  /** Nearest node under a world point via the grid's 3×3 neighborhood —
   *  O(cell occupancy), never O(n). Returns -1 for a miss. */
  function pick(wx: number, wy: number): number {
    if (!gridValid || !pos || n === 0) return -1;
    const slop = 5 / cam.k; // a few screen px of forgiveness, in world units
    const cx = Math.floor((wx - gridMinX) / gridCell);
    const cy = Math.floor((wy - gridMinY) / gridCell);
    let best = -1;
    let bestD2 = Infinity;
    for (let gy = cy - 1; gy <= cy + 1; gy++) {
      if (gy < 0 || gy >= gridRows) continue;
      for (let gx = cx - 1; gx <= cx + 1; gx++) {
        if (gx < 0 || gx >= gridCols) continue;
        const c = gy * gridCols + gx;
        for (let s = gridStart[c]; s < gridStart[c + 1]; s++) {
          const i = gridItems[s];
          const dx = pos[i * 2] - wx;
          const dy = pos[i * 2 + 1] - wy;
          const d2 = dx * dx + dy * dy;
          const r = Math.max(radii[i] * nodeScale, 3 / cam.k) + slop;
          if (d2 <= r * r && d2 < bestD2) {
            bestD2 = d2;
            best = i;
          }
        }
      }
    }
    return best;
  }

  // ── Hover ───────────────────────────────────────────────────────────────
  function setHover(i: number): void {
    if (i === hoverIdx) return;
    if (hoverIdx >= 0 && hoverIdx < hoverMark.length) {
      hoverMark[hoverIdx] = 0;
      for (let s = adjOff[hoverIdx]; s < adjOff[hoverIdx + 1]; s++) hoverMark[adjList[s]] = 0;
    }
    hoverIdx = i;
    if (i >= 0 && i < hoverMark.length) {
      hoverMark[i] = 1;
      for (let s = adjOff[i]; s < adjOff[i + 1]; s++) hoverMark[adjList[s]] = 1;
      hoverTip = { ...hoverTip, title: titles[i] ?? '', meta: metas[i] ?? '' };
    }
    invalidate();
  }

  function readListItem(idx: number): GraphListItem | null {
    const o = idx < labelOrder.length ? labelOrder[idx] : idx;
    if (o >= n) return null;
    const f = flagsArr[o];
    return {
      index: o, path: paths[o], title: titles[o] || paths[o], meta: metas[o] ?? '',
      degree: deg[o] ?? 0, isGroup: Boolean(f & F_GROUP), isGhost: Boolean(f & F_GHOST), isTag: Boolean(f & F_TAG),
    };
  }
  function onListOpen(item: GraphListItem, newTab: boolean): void {
    if (item.isGroup) toggleGroup(item.title);
    else if (item.isTag) vault.searchTag(item.title.replace(/^#/, ''));
    else if (item.isGhost) {
      const p = item.path.endsWith('.md') ? item.path : `${item.path}.md`;
      void confirmer.ask(`Create “${p}”?`, { title: 'Create note', confirmLabel: 'Create', danger: false }).then((ok) => {
        if (ok) void vault.createNote(p, `# ${item.title}\n\n`);
      });
    } else void vault.open(item.path, { newTab });
  }
  function onListCopy(item: GraphListItem): void {
    void copyWithToast(`[[${item.path.replace(/\.md$/i, '')}]]`, 'wikilink');
  }

  // ── Camera helpers ──────────────────────────────────────────────────────
  function toWorld(mx: number, my: number): { x: number; y: number } {
    return { x: (mx - cssW / 2) / cam.k + cam.x, y: (my - cssH / 2) / cam.k + cam.y };
  }

  function fit(): void {
    if (!pos || n === 0) return;
    let minx = Infinity, miny = Infinity, maxx = -Infinity, maxy = -Infinity;
    for (let i = 0; i < n; i++) {
      const x = pos[i * 2], y = pos[i * 2 + 1];
      if (x < minx) minx = x; if (x > maxx) maxx = x;
      if (y < miny) miny = y; if (y > maxy) maxy = y;
    }
    const bw = Math.max(maxx - minx, 1), bh = Math.max(maxy - miny, 1);
    cam.k = Math.min(4, Math.max(0.02, Math.min((cssW * 0.9) / bw, (cssH * 0.9) / bh)));
    cam.x = (minx + maxx) / 2; cam.y = (miny + maxy) / 2;
    syncZoom(); invalidate();
  }

  function fitMatches(): void {
    if (!pos || !matched || matchCount === 0) return;
    let minx = Infinity, miny = Infinity, maxx = -Infinity, maxy = -Infinity;
    for (let i = 0; i < n; i++) {
      if (!matched[i]) continue;
      const x = pos[i * 2], y = pos[i * 2 + 1];
      if (x < minx) minx = x; if (x > maxx) maxx = x;
      if (y < miny) miny = y; if (y > maxy) maxy = y;
    }
    if (!Number.isFinite(minx)) return;
    const bw = Math.max(maxx - minx, 80), bh = Math.max(maxy - miny, 80);
    cam.k = Math.min(4, Math.max(0.15, Math.min((cssW * 0.8) / bw, (cssH * 0.8) / bh)));
    cam.x = (minx + maxx) / 2; cam.y = (miny + maxy) / 2;
    syncZoom(); invalidate();
  }

  // ── Rendering (dirty flag + on-demand rAF, see invalidate()) ─────────────
  function draw(): void {
    if (!ctx) return;
    const w = cssW, h = cssH;
    ctx.clearRect(0, 0, w, h);
    if (!pos || n === 0) return;
    const k = cam.k;
    const ox = w / 2 - cam.x * k;
    const oy = h / 2 - cam.y * k;
    // Visible world rect + margin (labels/large nodes bleed past centers).
    const mg = 40 / k;
    const wx0 = -ox / k - mg, wx1 = (w - ox) / k + mg;
    const wy0 = -oy / k - mg, wy1 = (h - oy) / k + mg;

    const dimming = hoverIdx >= 0 || matched !== null;

    // ── Edges: one batched path for the base style. Past the draw budget,
    // sample deterministically by index stride (stable frame-to-frame) and
    // fade the survivors so density still reads without 2M strokes.
    const stride = Math.max(1, Math.ceil(E / EDGE_DRAW_BUDGET));
    let eAlpha = Math.min(0.3, 0.3 / Math.sqrt(stride)) + 0.06;
    if (dimming) eAlpha = 0.05;
    ctx.strokeStyle = theme.dim;
    ctx.globalAlpha = eAlpha;
    if (edgeW) {
      // Rolled up: apply draw budget and batch into 4 width buckets.
      ctx.globalAlpha = Math.max(eAlpha, dimming ? 0.05 : 0.22);
      const scaleK = Math.min(1.5, k);
      for (let bucket = 0; bucket < 4; bucket++) {
        ctx.lineWidth = Math.max(0.5, linkWidth * (0.5 + (bucket / 3) * 3.5) * scaleK);
        ctx.beginPath();
        let any = false;
        for (let e = 0; e < E; e += stride) {
          const b = Math.min(3, Math.floor(Math.sqrt(edgeW[e] / maxEdgeW) * 3.99));
          if (b !== bucket) continue;
          const a = edges[e * 2], bNode = edges[e * 2 + 1];
          const xa = pos[a * 2], ya = pos[a * 2 + 1];
          const xb = pos[bNode * 2], yb = pos[bNode * 2 + 1];
          if ((xa < wx0 && xb < wx0) || (xa > wx1 && xb > wx1)) continue;
          if ((ya < wy0 && yb < wy0) || (ya > wy1 && yb > wy1)) continue;
          ctx.moveTo(xa * k + ox, ya * k + oy);
          ctx.lineTo(xb * k + ox, yb * k + oy);
          any = true;
        }
        if (any) ctx.stroke();
      }
    } else {
      ctx.lineWidth = Math.max(0.4, linkWidth * Math.min(1.5, k));
      ctx.beginPath();
      for (let e = 0; e < E; e += stride) {
        const a = edges[e * 2], b = edges[e * 2 + 1];
        const xa = pos[a * 2], ya = pos[a * 2 + 1];
        const xb = pos[b * 2], yb = pos[b * 2 + 1];
        // Cull: both endpoints beyond the same viewport side can't cross it.
        if ((xa < wx0 && xb < wx0) || (xa > wx1 && xb > wx1)) continue;
        if ((ya < wy0 && yb < wy0) || (ya > wy1 && yb > wy1)) continue;
        ctx.moveTo(xa * k + ox, ya * k + oy);
        ctx.lineTo(xb * k + ox, yb * k + oy);
      }
      ctx.stroke();
    }

    // Hovered node's edges: second batched path, culled + degree-budgeted.
    if (hoverIdx >= 0) {
      const i = hoverIdx;
      const x0 = pos[i * 2], y0 = pos[i * 2 + 1];
      const sx = x0 * k + ox, sy = y0 * k + oy;
      const start = adjOff[i], end = adjOff[i + 1];
      const hStride = Math.max(1, Math.ceil((end - start) / HOVER_EDGE_BUDGET));
      ctx.strokeStyle = theme.accent;
      ctx.globalAlpha = 0.85;
      ctx.lineWidth = Math.max(0.7, linkWidth * Math.min(2, k));
      ctx.beginPath();
      for (let s = start; s < end; s += hStride) {
        const nb = adjList[s];
        const xb = pos[nb * 2], yb = pos[nb * 2 + 1];
        if ((x0 < wx0 && xb < wx0) || (x0 > wx1 && xb > wx1)) continue;
        if ((y0 < wy0 && yb < wy0) || (y0 > wy1 && yb > wy1)) continue;
        ctx.moveTo(sx, sy);
        ctx.lineTo(xb * k + ox, yb * k + oy);
      }
      ctx.stroke();
    }

    // ── Nodes. Fill by group color; ghosts gray; tags outline-only when big
    // enough to read. Sub-1.5px nodes use fillRect (much cheaper than arc).
    // fillStyle changes are batched implicitly: folder-grouped payloads keep
    // same-group nodes index-adjacent, so the cache below rarely misses.
    let lastFill = '';
    // Ghost (unresolved-link) nodes: the dim text token, never a hex.
    const ghostFill = theme.dim;
    for (let i = 0; i < n; i++) {
      const x = pos[i * 2], y = pos[i * 2 + 1];
      if (x < wx0 || x > wx1 || y < wy0 || y > wy1) continue;
      const f = flagsArr[i];
      const sr = Math.max(radii[i] * nodeScale * k, 0.7);
      const sx = x * k + ox, sy = y * k + oy;
      let a = 1;
      if (hoverIdx >= 0) a = hoverMark[i] ? 1 : 0.12;
      if (matched) a = Math.min(a, matched[i] ? 1 : 0.1);
      ctx.globalAlpha = a;
      const fill = f & F_GHOST ? ghostFill : (groupColors[groupsArr[i]] ?? theme.accent);
      if (f & F_TAG && sr > 2) {
        // Tag node: outline style — visibly "not a note".
        ctx.strokeStyle = fill;
        ctx.lineWidth = Math.max(1, sr * 0.28);
        ctx.beginPath();
        ctx.arc(sx, sy, sr * 0.85, 0, Math.PI * 2);
        ctx.stroke();
        continue;
      }
      if (fill !== lastFill) {
        ctx.fillStyle = fill;
        lastFill = fill;
      }
      if (sr < 1.5) {
        ctx.fillRect(sx - sr, sy - sr, sr * 2, sr * 2);
      } else {
        ctx.beginPath();
        ctx.arc(sx, sy, sr, 0, Math.PI * 2);
        ctx.fill();
        if (f & F_GROUP) {
          // Rolled node: a ring marks it as a container you can click open.
          ctx.strokeStyle = theme.text;
          ctx.globalAlpha = a * 0.55;
          ctx.lineWidth = 1.5;
          ctx.beginPath();
          ctx.arc(sx, sy, sr + 2, 0, Math.PI * 2);
          ctx.stroke();
          ctx.globalAlpha = a;
        }
        if (f & F_GHOST && sr > 3) {
          // Ghost: dashed ring marks the unresolved target.
          ctx.strokeStyle = theme.dim;
          ctx.lineWidth = 1;
          ctx.setLineDash([3, 2]);
          ctx.beginPath();
          ctx.arc(sx, sy, sr + 1.5, 0, Math.PI * 2);
          ctx.stroke();
          ctx.setLineDash([]);
        }
      }
    }

    // ── Labels: only past the zoom threshold, top-degree first, per-frame
    // budget, fading in with zoom. Skipped entirely while the sim is hot so
    // early (fast-moving) frames stay cheap.
    ctx.globalAlpha = 1;
    if (k >= labelZoom && alphaLive < 0.3) {
      const fade = Math.min(1, (k - labelZoom) / (labelZoom * 0.5 + 0.01));
      ctx.font = '11px -apple-system, BlinkMacSystemFont, sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'top';
      ctx.fillStyle = theme.text;
      let budget = LABEL_BUDGET;
      const scan = Math.min(n, LABEL_SCAN_CAP);
      for (let o = 0; o < scan && budget > 0; o++) {
        const i = labelOrder[o];
        if (i === hoverIdx) continue; // hovered label drawn last, always
        const x = pos[i * 2], y = pos[i * 2 + 1];
        if (x < wx0 || x > wx1 || y < wy0 || y > wy1) continue;
        let a = fade * 0.85;
        if (hoverIdx >= 0 && !hoverMark[i]) a *= 0.25;
        if (matched && !matched[i]) a *= 0.2;
        ctx.globalAlpha = a;
        ctx.fillText(titles[i], x * k + ox, y * k + oy + radii[i] * nodeScale * k + 3);
        budget--;
      }
    }

    // Hovered node: accent ring + its label regardless of zoom.
    if (hoverIdx >= 0) {
      const i = hoverIdx;
      const sx = pos[i * 2] * k + ox, sy = pos[i * 2 + 1] * k + oy;
      const sr = Math.max(radii[i] * nodeScale * k, 0.7);
      ctx.globalAlpha = 1;
      ctx.strokeStyle = theme.accent;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.arc(sx, sy, sr + 2.5, 0, Math.PI * 2);
      ctx.stroke();
      ctx.font = '11px -apple-system, BlinkMacSystemFont, sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'top';
      ctx.fillStyle = theme.text;
      ctx.fillText(titles[i], sx, sy + sr + 4);
    }
    ctx.globalAlpha = 1;
  }

  // ── Pointer interactions (listeners attached imperatively — the canvas is
  // a pure drawing surface, so no template a11y handlers) ──────────────────
  let dragMode: 'none' | 'pan' | 'node' = 'none';
  let dragI = -1;
  let downX = 0;
  let downY = 0;
  let panCamX = 0;
  let panCamY = 0;
  let movedFar = false;

  function localXY(e: PointerEvent | WheelEvent | MouseEvent): { x: number; y: number } {
    const r = canvasEl.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  }

  function onPointerDown(e: PointerEvent): void {
    if (e.button !== 0) return;
    const p = localXY(e);
    downX = p.x;
    downY = p.y;
    movedFar = false;
    const w = toWorld(p.x, p.y);
    const i = pick(w.x, w.y);
    if (i >= 0) {
      dragMode = 'node';
      dragI = i;
      draggingNode = true;
      wpost({ t: 'pin', i, x: w.x, y: w.y }); // dragging pins the node
    } else {
      dragMode = 'pan';
      panCamX = cam.x;
      panCamY = cam.y;
    }
    canvasEl.setPointerCapture(e.pointerId);
  }

  function onPointerMove(e: PointerEvent): void {
    const p = localXY(e);
    if (Math.abs(p.x - downX) + Math.abs(p.y - downY) > CLICK_SLOP) movedFar = true;
    if (dragMode === 'node') {
      const w = toWorld(p.x, p.y);
      wpost({ t: 'drag', i: dragI, x: w.x, y: w.y });
      return;
    }
    if (dragMode === 'pan') {
      cam.x = panCamX - (p.x - downX) / cam.k;
      cam.y = panCamY - (p.y - downY) / cam.k;
      invalidate();
      return;
    }
    // Idle move: hover pick (grid — never O(n)) + tooltip anchor.
    const w = toWorld(p.x, p.y);
    setHover(pick(w.x, w.y));
    if (hoverIdx >= 0) {
      hoverTip = {
        x: Math.max(8, Math.min(cssW - 268, p.x + 14)),
        y: Math.max(8, Math.min(cssH - 36, p.y + 10)),
        title: titles[hoverIdx] ?? '', meta: metas[hoverIdx] ?? '',
      };
    }
  }

  function onPointerUp(e: PointerEvent): void {
    if (dragMode === 'none') return; // capture-less up (e.g. re-entry) — ignore
    if (dragMode === 'node' && !movedFar) {
      // A stationary press on a node is a click: a rolled-up node drills open
      // (that group alone expands into its notes); real notes open; ghost
      // nodes prompt to create the missing note.
      const f = flagsArr[dragI];
      if (f & F_GROUP) {
        toggleGroup(titles[dragI]);
      } else if (f & F_GHOST) {
        const raw = (titles[dragI] || paths[dragI] || '').trim();
        if (raw) {
          const p = raw.endsWith('.md') ? raw : `${raw}.md`;
          void confirmer.ask(`Create “${p}”?`, { title: 'Create note', confirmLabel: 'Create', danger: false }).then((ok) => {
            if (ok) void vault.createNote(p, `# ${raw}\n\n`);
          });
        }
      } else if (!(f & F_TAG)) {
        void vault.open(paths[dragI]);
      }
    }
    if (dragMode === 'node') rebuildGrid(); // dropped node moved — grid must know
    dragMode = 'none';
    dragI = -1;
    draggingNode = false;
    if (canvasEl.hasPointerCapture(e.pointerId)) canvasEl.releasePointerCapture(e.pointerId);
  }

  function onDblClick(e: MouseEvent): void {
    const p = localXY(e);
    const w = toWorld(p.x, p.y);
    const i = pick(w.x, w.y);
    if (i >= 0) {
      wpost({ t: 'release', i }); // double-click a node → unpin it
    } else {
      fit(); // double-click background → reset zoom-to-fit
    }
  }

  function onWheel(e: WheelEvent): void {
    e.preventDefault();
    const p = localXY(e);
    const w = toWorld(p.x, p.y); // keep this world point under the cursor
    cam.k = Math.min(20, Math.max(0.02, cam.k * Math.exp(-e.deltaY * 0.0015)));
    cam.x = w.x - (p.x - cssW / 2) / cam.k;
    cam.y = w.y - (p.y - cssH / 2) / cam.k;
    syncZoom();
    invalidate();
  }

  function onContextMenu(e: MouseEvent): void {
    const p = localXY(e);
    const w = toWorld(p.x, p.y);
    const i = pick(w.x, w.y);
    if (i < 0) return;
    e.preventDefault();
    const f = flagsArr[i];
    const nodePath = paths[i];
    const title = titles[i] || nodePath;
    if (f & F_GROUP) {
      ctxMenu.show(e, [{ label: `Expand ${title}`, icon: 'maximize', action: () => toggleGroup(title) }]);
      return;
    }
    if (f & F_TAG) {
      ctxMenu.show(e, [{ label: `Search ${title}`, icon: 'search', action: () => vault.searchTag(title.replace(/^#/, '')) }]);
      return;
    }
    const isGhost = Boolean(f & F_GHOST);
    const wiki = `[[${nodePath.replace(/\.md$/i, '')}]]`;
    ctxMenu.show(e, [
      ...(isGhost
        ? [{ label: `Create “${title}”`, icon: 'plus' as const, action: () => void vault.createNote(nodePath.endsWith('.md') ? nodePath : `${nodePath}.md`, `# ${title}\n\n`) }]
        : [
            { label: 'Open', icon: 'note' as const, action: () => void vault.open(nodePath) },
            { label: 'Open in new tab', icon: 'external' as const, action: () => void vault.open(nodePath, { newTab: true }) },
          ]),
      { label: 'Focus neighborhood', icon: 'target', action: () => { addAnchor(nodePath); panel.set(true); } },
      { label: 'Unpin node', icon: 'pin', action: () => wpost({ t: 'release', i }) },
      { separator: true },
      { label: 'Copy wikilink', icon: 'link', action: () => void copyWithToast(wiki, 'wikilink') },
    ]);
  }

  function onGraphKeydown(e: KeyboardEvent): void {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const tag = (e.target as HTMLElement | null)?.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
    if (e.key === '+' || e.key === '=') { e.preventDefault(); zoomBy(1.25); }
    else if (e.key === '-' || e.key === '_') { e.preventDefault(); zoomBy(0.8); }
    else if (e.key === '0') { e.preventDefault(); resetZoom100(); }
    else if (e.key === 'f' || e.key === 'F') { e.preventDefault(); fit(); }
  }

  function onPointerLeave(): void {
    if (dragMode === 'none') setHover(-1);
  }

  // ── Mount: canvas sizing (DPR-aware), rAF loop, listeners, theme watch ───
  $effect(() => {
    ctx = canvasEl.getContext('2d');
    readTheme();

    const ro = new ResizeObserver(() => {
      const r = rootEl.getBoundingClientRect();
      cssW = Math.max(1, Math.round(r.width));
      cssH = Math.max(1, Math.round(r.height));
      const dpr = window.devicePixelRatio || 1;
      canvasEl.width = Math.round(cssW * dpr);
      canvasEl.height = Math.round(cssH * dpr);
      ctx?.setTransform(dpr, 0, 0, dpr, 0, 0);
      invalidate();
    });
    ro.observe(rootEl);

    // Theme/scheme flips re-read the CSS vars + rebuild the group palette.
    const mo = new MutationObserver(() => {
      readTheme();
      invalidate();
    });
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'data-scheme'] });

    // Wheel must be non-passive (we preventDefault to own the zoom gesture).
    canvasEl.addEventListener('wheel', onWheel, { passive: false });
    canvasEl.addEventListener('pointerdown', onPointerDown);
    canvasEl.addEventListener('pointermove', onPointerMove);
    canvasEl.addEventListener('pointerup', onPointerUp);
    canvasEl.addEventListener('pointerleave', onPointerLeave);
    canvasEl.addEventListener('dblclick', onDblClick);
    canvasEl.addEventListener('contextmenu', onContextMenu);

    painting = true;
    invalidate();

    return () => {
      painting = false;
      cancelAnimationFrame(raf);
      raf = 0;
      ro.disconnect();
      mo.disconnect();
      canvasEl.removeEventListener('wheel', onWheel);
      canvasEl.removeEventListener('pointerdown', onPointerDown);
      canvasEl.removeEventListener('pointermove', onPointerMove);
      canvasEl.removeEventListener('pointerup', onPointerUp);
      canvasEl.removeEventListener('pointerleave', onPointerLeave);
      canvasEl.removeEventListener('dblclick', onDblClick);
      canvasEl.removeEventListener('contextmenu', onContextMenu);
      reqSeq++; // drop any in-flight fetch
      worker?.terminate();
      worker = null;
    };
  });
</script>

<svelte:window onkeydown={onGraphKeydown} />

<div class="graph-row">
<div
  class="graph-root"
  bind:this={rootEl}
  role="region"
  aria-label={nodeCount ? `Link graph of ${vault.current?.name ?? 'this vault'}: ${nodeCount} notes. Use the file tree or search to open a note.` : 'Link graph'}
>
  <canvas bind:this={canvasEl} class:grabbable={hoverIdx < 0} aria-hidden="true"></canvas>

  {#if !loading && errorMsg && nodeCount > 0}
    <div class="graph-error-bar">
      <LoadState what="the graph" variant="compact" error={errorMsg} onretry={() => retryTick++} />
    </div>
  {/if}

  {#if !vault.current}
    <div class="empty">No vault selected</div>
  {:else if !loading && nodeCount === 0 && errorMsg}
    <div class="empty empty-error">
      <LoadState what="the graph" variant="compact" error={errorMsg} empty={true} onretry={() => retryTick++} />
    </div>
  {:else if !loading && nodeCount === 0}
    <div class="empty empty-error">
      {#if local && !vault.notePath}
        <EmptyState icon="share" title="No active note" body="Open a note to see its local neighborhood graph." />
      {:else if hasFocus && rawNodeCount > 0}
        <EmptyState icon="filter" title="Nothing matches this focus" body={`${rawNodeCount.toLocaleString()} nodes are filtered out.`} actionLabel="Reset focus" onaction={resetFocus} />
      {:else}
        <EmptyState icon="note" title="Nothing to graph yet" body="This vault has no notes to link together yet." actionLabel={onNewNote ? 'New note' : undefined} actionIcon={onNewNote ? 'plus' : undefined} onaction={onNewNote} />
      {/if}
    </div>
  {/if}

  <!-- Status strip: counts, truncation warning, sim state, stop/resume. -->
  <div class="statusbar">
    <span class="counts">
      {#if hasFocus}
        {nodeCount.toLocaleString()} / {rawNodeCount.toLocaleString()} nodes ·
        {edgeCount.toLocaleString()} / {rawEdgeCount.toLocaleString()} links
      {:else}
        {nodeCount.toLocaleString()} nodes · {edgeCount.toLocaleString()} links
      {/if}
    </span>
    {#if truncated}<Badge tone="warn" label={truncated.label} title={truncated.title} />{/if}
    {#if loading}
      <Badge label="Loading graph…" />
    {:else if alphaLive > 0.02 && !stopped}
      <Badge tone="accent" label="Simulating…" />
    {/if}
    {#if nodeCount > 0}
      <button class="mini" onclick={toggleSim}>{stopped ? 'Resume' : 'Stop'} layout</button>
    {/if}
  </div>

  {#if nodeCount > 0}
    <div class="zoom-hud" role="group" aria-label="Graph zoom controls">
      <button type="button" class="mini" aria-label="Zoom out" title="Zoom out (-)" onclick={() => zoomBy(0.8)}><Icon name="minus" size={12} /></button>
      <button type="button" class="mini zoom-pct" title="Reset zoom to 100% (0)" onclick={resetZoom100}>{zoomPct}%</button>
      <button type="button" class="mini" aria-label="Zoom in" title="Zoom in (+)" onclick={() => zoomBy(1.25)}><Icon name="plus" size={12} /></button>
      <button type="button" class="mini" title="Fit graph to view (F)" onclick={fit}>Fit</button>
    </div>
  {/if}

  {#if !panel.open}
    <button class="mini panel-open" onclick={() => panel.set(true)} aria-label="Graph controls" title="Graph controls: filter, focus, forces, display (⌥⌘B)" data-testid="vault-graph-controls">
      <Icon name="filter" size={12} /> Controls
    </button>
  {/if}

  <!-- Hover tooltip (title). -->
  {#if hoverIdx >= 0 && !draggingNode && hoverTip.title}
    <div class="tooltip" style="left:{hoverTip.x}px; top:{hoverTip.y}px">
      {hoverTip.title}{#if hoverTip.meta}<span class="tmeta">{hoverTip.meta}</span>{/if}
    </div>
  {/if}
</div>
<DetailPane
  module="vault"
  pane="graph"
  title="Graph"
  control={panel}
  legacy={{ w: 'otto_vault_graph_panel_width' }}
  testid="vault-graph-panel"
>
    <div class="panel-body">
      <input
        dir="ltr"
        class="filter"
        type="text"
        placeholder="Filter titles… (Enter fits matches)"
        aria-label="Filter titles"
        bind:value={filter}
        onkeydown={(e) => { if (e.key === 'Enter') fitMatches(); else if (e.key === 'Escape' && filter) filter = ''; }}
      />
      {#if filter.trim()}
        <div class="match-bar">
          <span>{matchCount} {matchCount === 1 ? 'match' : 'matches'}</span>
          {#if matchCount > 0}<button type="button" class="link" onclick={fitMatches}>Fit matches</button>{/if}
          <button type="button" class="link" onclick={() => (filter = '')}>Clear</button>
        </div>
      {/if}
      {#key dataRev}
        <GraphAccessList
          {nodeCount}
          {filter}
          readItem={readListItem}
          onOpen={onListOpen}
          onFocus={(item) => addAnchor(item.path)}
          onCopy={onListCopy}
          onHover={setHover}
        />
      {/key}

      <div class="sec">
        Focus
        {#if hasFocus}
          <button class="link" onclick={resetFocus}>reset</button>
        {/if}
      </div>

      <!-- Anchors: keep only what's within N hops of these notes. -->
      {#if anchorPaths.length}
        <div class="chips">
          {#each anchorPaths as a (a)}
            <button
              class="ftoken"
              title={a}
              onclick={() => (anchorPaths = anchorPaths.filter((x) => x !== a))}
            >
              <span class="ftoken-t">{a.split('/').pop()?.replace(/\.md$/, '')}</span>
              <Icon name="x" size={12} />
            </button>
          {/each}
        </div>
        <label class="row">
          <span>Hops</span>
          <input type="range" min="0" max="3" step="1" bind:value={hops} />
          <span class="val">{hops}</span>
        </label>
      {/if}
      <div class="typeahead">
        <input dir="auto"
          class="filter"
          type="text"
          placeholder="Anchor on a note…"
          aria-label="Anchor on a note"
          bind:value={anchorQuery}
        />
        {#if anchorHits.length}
          <ul class="hits">
            {#each anchorHits as h (h.path)}
              <li>
                <button onclick={() => addAnchor(h.path)} title={h.path}>{h.title}</button>
              </li>
            {/each}
          </ul>
        {/if}
      </div>

      <!-- Services (top-level bundles). -->
      {#if serviceFacets.length > 1}
        <div class="sec sub">
          Services
          {#if selServices.length}
            <button class="link" onclick={() => (selServices = [])}>all</button>
          {/if}
        </div>
        {#if serviceFacets.length > 8}
          <input dir="auto" class="filter" type="text" placeholder="Find service…" aria-label="Find service" bind:value={svcQuery} />
        {/if}
        <div class="facets">
          {#each svcShown as f (f.label)}
            <label class="chk">
              <input
                type="checkbox"
                checked={selServices.includes(f.label)}
                onchange={() => (selServices = toggleIn(selServices, f.label))}
              />
              <span class="fl" title={f.label}>{f.label}</span>
              <span class="fc">{f.count.toLocaleString()}</span>
            </label>
          {/each}
        </div>
      {/if}

      <!-- Types (OKF frontmatter `type`, case-folded server-side). -->
      {#if typeFacets.length > 1}
        <div class="sec sub">
          Types
          {#if selTypes.length}
            <button class="link" onclick={() => (selTypes = [])}>all</button>
          {/if}
        </div>
        <div class="facets">
          {#each typeFacets as f (f.label)}
            <label class="chk">
              <input
                type="checkbox"
                checked={selTypes.includes(f.label)}
                onchange={() => (selTypes = toggleIn(selTypes, f.label))}
              />
              <span class="fl" title={f.label}>{f.label}</span>
              <span class="fc">{f.count.toLocaleString()}</span>
            </label>
          {/each}
        </div>
      {/if}

      <!-- Tags (cut across services). -->
      {#if tagFacets.length}
        <div class="sec sub">
          Tags
          {#if selTags.length}
            <button class="link" onclick={() => (selTags = [])}>all</button>
          {/if}
        </div>
        {#if tagFacets.length > 8}
          <input dir="auto" class="filter" type="text" placeholder="Find tag…" aria-label="Find tag" bind:value={tagQuery} />
        {/if}
        <div class="facets">
          {#each tagShown as f (f.label)}
            <label class="chk">
              <input
                type="checkbox"
                checked={selTags.includes(f.label)}
                onchange={() => (selTags = toggleIn(selTags, f.label))}
              />
              <span class="fl" title={f.label}>#{f.label}</span>
              <span class="fc">{f.count.toLocaleString()}</span>
            </label>
          {/each}
        </div>
      {/if}

      <div class="sec">View</div>
      <label class="row">
        <span>Roll up</span>
        <select
          value={rollup}
          onchange={(e) => {
            rollup = e.currentTarget.value as 'none' | 'service' | 'type';
            expandedGroups = [];
          }}
        >
          <option value="none">off — notes</option>
          <option value="service">by service</option>
          <option value="type">by type</option>
        </select>
      </label>
      {#if rollup !== 'none'}
        <div class="hint">Click a node to expand that group into its notes.</div>
        {#if expandedGroups.length}
          <div class="chips">
            {#each expandedGroups as g (g)}
              <button class="ftoken" title="Collapse {g}" onclick={() => toggleGroup(g)}><span class="ftoken-t">{g}</span> <Icon name="x" size={12} /></button>
            {/each}
          </div>
        {/if}
      {/if}
      <label class="row">
        <span>Color by</span>
        <select
          value={colorBy}
          onchange={(e) => (colorBy = e.currentTarget.value as 'service' | 'type')}
        >
          <option value="service">service</option>
          <option value="type">type</option>
        </select>
      </label>

      <div class="sec">Include</div>
      <label class="chk"><input type="checkbox" bind:checked={showTags} /> Tag nodes</label>
      <label class="chk"><input type="checkbox" bind:checked={showOrphans} /> Orphans</label>
      <label class="chk"><input type="checkbox" bind:checked={showGhosts} /> Unresolved</label>
      <label class="chk"><input type="checkbox" bind:checked={showReserved} /> Reserved files</label>
      {#if local}
        <label class="row">
          <span>Depth</span>
          <input type="range" min="1" max="3" step="1" bind:value={depth} />
          <span class="val">{depth}</span>
        </label>
      {/if}

      <div class="sec">Forces <button type="button" class="link" onclick={resetForces}>reset</button></div>
      <label class="row">
        <span>Center</span>
        <input type="range" min="0" max="1" step="0.01" bind:value={fCenter} />
        <span class="val">{fCenter.toFixed(2)}</span>
      </label>
      <label class="row">
        <span>Repel</span>
        <input type="range" min="0" max="2" step="0.05" bind:value={fRepel} />
        <span class="val">{fRepel.toFixed(2)}</span>
      </label>
      <label class="row">
        <span>Link</span>
        <input type="range" min="0" max="2" step="0.05" bind:value={fLink} />
        <span class="val">{fLink.toFixed(2)}</span>
      </label>
      <label class="row">
        <span>Distance</span>
        <input type="range" min="10" max="300" step="5" bind:value={fDist} />
        <span class="val">{fDist}</span>
      </label>

      <div class="sec">Display <button type="button" class="link" onclick={resetDisplay}>reset</button></div>
      <label class="row">
        <span>Node size</span>
        <input type="range" min="0.3" max="3" step="0.1" bind:value={nodeScale} />
        <span class="val">{nodeScale.toFixed(1)}</span>
      </label>
      <label class="row">
        <span>Link width</span>
        <input type="range" min="0.2" max="3" step="0.1" bind:value={linkWidth} />
        <span class="val">{linkWidth.toFixed(1)}</span>
      </label>
      <label class="row">
        <span>Text fade</span>
        <input type="range" min="0.2" max="4" step="0.1" bind:value={labelZoom} />
        <span class="val">{labelZoom.toFixed(1)}</span>
      </label>
    </div>
</DetailPane>
</div>

<style>
  .graph-row { display: flex; width: 100%; height: 100%; min-width: 0; min-height: 0; }
  .panel-open { position: absolute; top: 8px; inset-inline-end: 8px; z-index: 3; display: inline-flex; align-items: center; gap: 4px; }
  .graph-root { position: relative; flex: 1; min-width: 0; height: 100%; overflow: hidden; background: var(--bg); }
  canvas { position: absolute; inset: 0; width: 100%; height: 100%; touch-action: none; cursor: pointer; }
  canvas.grabbable { cursor: grab; }
  .empty { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center; color: var(--text-dim); font-size: var(--fs-m); pointer-events: none; padding: 20px; text-align: center; }
  .empty-error { pointer-events: auto; }
  .statusbar {
    position: absolute; inset-inline-start: 10px; bottom: 10px; display: flex; align-items: center; gap: 8px;
    flex-wrap: wrap; max-width: calc(100% - 220px); font-size: var(--fs-xs); color: var(--text-dim);
    background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-m); box-shadow: var(--shadow-card); padding: 4px 8px;
  }
  .zoom-hud {
    position: absolute; inset-inline-end: 10px; bottom: 10px; display: inline-flex; align-items: center; gap: 4px;
    background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-m); box-shadow: var(--shadow-card); padding: 4px; z-index: 3;
  }
  .zoom-pct { min-width: 44px; font-variant-numeric: tabular-nums; }
  .match-bar { display: flex; align-items: center; gap: 8px; font-size: var(--fs-xs); color: var(--text-dim); padding-block: 2px; }
  .mini { font-size: var(--fs-xs); padding: 2px 6px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); cursor: pointer; display: inline-flex; align-items: center; justify-content: center; }
  .mini:hover { border-color: var(--accent); }
  .graph-error-bar { position: absolute; top: 8px; inset-inline-start: 10px; max-width: calc(100% - 20px); z-index: 3; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-m); box-shadow: var(--shadow-card); }
  .panel-body { padding-block: 10px 12px; padding-inline: 16px; font-size: var(--fs-xs); display: flex; flex-direction: column; gap: 4px; flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain; }
  .panel-body > * { flex-shrink: 0; }
  .filter { width: 100%; padding: 4px 6px; font-size: var(--fs-xs); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); color: var(--text); }
  .sec { display: flex; align-items: baseline; justify-content: space-between; gap: 6px; margin-top: 6px; font-size: var(--fs-xs); font-weight: 600; letter-spacing: 0.06em; text-transform: uppercase; color: var(--text-dim); position: sticky; top: 0; z-index: 1; padding-block: 2px; background: var(--surface); }
  .sec.sub { margin-top: 8px; opacity: 0.85; }
  .link { padding: 0; border: none; background: none; color: var(--accent-text); font-size: var(--fs-xs); letter-spacing: 0.06em; text-transform: uppercase; cursor: pointer; }
  .hint { color: var(--text-dim); font-size: var(--fs-xs); line-height: 1.35; }
  .facets { display: flex; flex-direction: column; gap: 2px; max-height: 340px; overflow-y: auto; overscroll-behavior: contain; padding-inline-end: 2px; }
  .fl { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fc { flex: 0 0 auto; color: var(--text-dim); font-variant-numeric: tabular-nums; font-size: var(--fs-xs); }
  .chips { display: flex; flex-wrap: wrap; gap: 2px; }
  .ftoken { display: inline-flex; align-items: center; gap: 4px; max-width: 100%; padding: 1px 6px; border: 1px solid var(--border); border-radius: 999px; background: var(--surface-2); color: var(--text); font-size: var(--fs-xs); cursor: pointer; white-space: nowrap; }
  .ftoken-t { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .ftoken:hover { border-color: var(--accent); }
  .typeahead { position: relative; }
  .hits { list-style: none; margin: 2px 0 0; padding: 0; max-height: 150px; overflow-y: auto; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); }
  .hits button { display: block; width: 100%; padding: 2px 6px; border: none; background: none; color: var(--text); font-size: var(--fs-xs); text-align: start; cursor: pointer; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hits button:hover { background: var(--accent-soft-strong); }
  .chk { display: flex; align-items: center; gap: 6px; cursor: pointer; }
  .chk input { margin: 0; }
  .row { display: flex; align-items: center; gap: 6px; }
  .row > span:first-child { flex: 0 0 62px; color: var(--text-dim); }
  .row input[type='range'] { flex: 1; min-width: 0; }
  .row select { flex: 1; font-size: var(--fs-xs); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); color: var(--text); padding: 2px 4px; }
  .val { flex: 0 0 30px; text-align: end; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .tooltip { position: absolute; max-width: 260px; padding: 2px 8px; font-size: var(--fs-xs); color: var(--text); background: color-mix(in srgb, var(--surface) 94%, transparent); border: 1px solid var(--border); border-radius: var(--radius-s); box-shadow: var(--glass-shadow); pointer-events: none; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; z-index: 2; }
  .tmeta { margin-inline-start: 6px; color: var(--text-dim); }
</style>
