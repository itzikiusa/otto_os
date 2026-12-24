<script lang="ts">
  import { safeJsonParseArray, safeJsonParseObject } from '../../lib/safeJson';
  // Tiled view: every active session in the workspace shown at once (loom-style).
  // Auto-flowing grid; the focused tile is the one that keyboard input / new
  // commands target.
  //
  // Live-tile budget — why this matters: each mounted SessionView opens a live
  // terminal WebSocket, and the daemon's ensure_live RESUMES a suspended session
  // on attach (~200 MB/agent). Mounting one terminal per session would therefore
  // wake every suspended agent the instant the tiled view opens, defeating the
  // idle-suspend memory design. Instead we only keep a bounded set of tiles
  // "live": tiles that are actually scrolled into view (IntersectionObserver),
  // capped at MAX_LIVE_TILES, plus the focused tile and any the user explicitly
  // attached. Off-screen / over-budget tiles render a lightweight placeholder
  // ("click to attach") and open no socket. Demoting a tile unmounts its
  // SessionView → Terminal's cleanup closes the WS → memory is reclaimed.
  import { onDestroy, untrack } from 'svelte';
  import SessionView from './SessionView.svelte';
  import PaneWorkspace from './PaneWorkspace.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const ThreadPane = lazyComponent(() => import('./AgentsThreadPane.svelte'));
  import { EMBED_SCROLLBACK } from '../../lib/components/termFlow';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import StatusDot from '../../lib/components/StatusDot.svelte';
  import { events } from '../../lib/events.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { sessionState, type SessionLike, type SessionStateInfo } from '../../lib/status';
  import Icon from '../../lib/components/Icon.svelte';
  import { focusAppContent } from '../../lib/announce.svelte';
  import { splitter } from '../../lib/paneResizer';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { winKey } from '../../lib/win';
  import { MAX_PANES, applyTileOrder } from '../../lib/stores/splitLayout';
  import { layout } from '../../lib/stores/splitLayout.svelte';
  import { liveTracks, type Tracks } from './tileTracks';
  import { createTiledMountState } from './paneMountQueue.svelte';
  import { isTermParked } from '../../lib/components/termPark';
  import { useRepoStatuses } from '../../lib/stores/repoStatuses.svelte';
  import { buildRepoPathMap, findRepoByPath, sessionMatcher, sessionBranch, sessionWorkspaceName } from './agentsInbox';
  import { agentsInboxState } from '../../lib/stores/agentsInboxState.svelte';
  import { startThreadFeeds } from './threadFeeds.svelte';

  let { onequalize, routedTile }: {
    onequalize?: (action: (() => void) | undefined) => void;
    routedTile?: string;
  } = $props();

  const MAX_LIVE_TILES = MAX_PANES;
  const TILE_SCROLLBACK = EMBED_SCROLLBACK;

  // The tiles are the current workspace's, whatever the list shows. With
  // ⋯ → Tiles from all workspaces the others' sessions are tiles too.
  const everyWorkspace = $derived(agentsInboxState.preferences.tileAllWorkspaces && ws.workspaces.length > 1);
  $effect(() => {
    if (!everyWorkspace) return;
    ws.otherWsWanted++;
    untrack(() => { if (!ws.otherWsFresh()) void ws.refreshOtherSessions(); });
    return () => void ws.otherWsWanted--;
  });
  const allOrdered = $derived(applyTileOrder([...ws.mainSessions, ...(everyWorkspace ? ws.otherAgentSessions : []), ...ws.threadPanes.map((id) => ({ id, thread: true as const }))], layout.tileOrder));
  const repoByPath = $derived(buildRepoPathMap(git.allRepos, git.repos));
  let threadFilters = $state.raw<Awaited<ReturnType<typeof startThreadFeeds>> | null>(null);
  $effect(() => {
    // Match opened chats with the same data as the Inbox, even if its list is hidden.
    if (threadFilters || ws.threadPanes.length === 0 || (ws.statusFilter !== 'needs' && !agentsInboxState.query.trim())) return;
    let mounted = true;
    void startThreadFeeds().then((modules) => { if (mounted) threadFilters = modules; }, () => {});
    return () => { mounted = false; };
  });
  // The filter below matches branch names, so keep them true while it is used.
  useRepoStatuses(() => (agentsInboxState.query.trim() ? ws.mainSessions.map((s) => findRepoByPath(s.cwd, repoByPath)?.id) : []));
  const ordered = $derived.by(() => {
    const q = agentsInboxState.query.trim().toLowerCase();
    const needsOnly = ws.statusFilter === 'needs';
    if (!needsOnly && !q) return allOrdered;
    const [threads, nav] = threadFilters ?? [];
    const matchesText = sessionMatcher(
      q,
      (id) => sessionWorkspaceName(id, ws.workspaceById),
      (session) => sessionBranch(session, repoByPath, (id) => git.statusById[id]?.branch ?? null),
    );
    return allOrdered.filter((s) => {
      // Opening from the phone list can clear a session's attention flag.
      if (s.id === routedTile) return true;
      const thread = 'thread' in s;
      const runtime = thread ? threads?.runtimeThreads.get(s.id) : null;
      const session = thread ? runtime && threads?.asThreadSession(runtime) : s;
      const idMatch = thread && s.id.toLowerCase().includes(q);
      if (!session) return !needsOnly && idMatch;
      if (needsOnly) {
        const waiting = thread && nav
          ? nav.threadClass(session, ws.unread[s.id] === true && ws.activeSessionId !== s.id, nav.threadLastKnownState(session)) === 'needs'
          : sessionState(session, ws.statusMap[s.id], ws.needsYou[s.id] === true).key === 'needs-you';
        if (!waiting) return false;
      }
      return idMatch || matchesText(session);
    });
  });
  // The focus of another workspace's tile ends with the tile, and with this view.
  $effect(() => {
    if (ws.guestId && !ordered.some((s) => s.id === ws.guestId)) ws.guestId = null;
  });
  onDestroy(() => (ws.guestId = null));
  // One text size: a narrow tile fits 80 columns with smaller text, and the wide one follows.
  let fitted = $state<Record<string, number>>({});
  const maxFont = $derived(Math.min(Infinity, ...ordered.map((s) => (mountedIds.has(s.id) ? fitted[s.id] ?? Infinity : Infinity))));
  const fontFit = (id: string) => ({ maxFont, onfontfit: (px: number) => { if (untrack(() => fitted[id]) !== px) fitted[id] = px; } });
  function clearFilters(): void {
    agentsInboxState.query = '';
    ws.statusFilter = null;
    void focusAppContent();
  }

  // Column count scales with tile count: 1→1, 2-4→2, 5-9→3, 10+→4, capped on
  // phone (1 col) and tablet (2 cols) so tiles stay readable.
  const cols = $derived.by(() => {
    const n = ordered.length;
    const raw = n <= 1 ? 1 : n <= 4 ? 2 : n <= 9 ? 3 : 4;
    if (viewport.isPhone) return 1;
    if (viewport.isTablet) return Math.min(2, raw);
    return raw;
  });

  // Explicit row count so every tile fits the viewport (no clipped bottom row).
  const rows = $derived(Math.max(1, Math.ceil(ordered.length / cols)));

  // ── Resizable tiles ──────────────────────────────────────────────────────
  // Every ROW of the grid is its own track list, so dragging the edge between
  // two tiles moves ONLY those two (the tile above / below keeps its width),
  // and the edge between two rows moves only those rows. Each tile also has a
  // corner grip that drags its width and height at once, like a window.
  // Weights are kept per grid SHAPE (`cols×rows`) and per workspace, so a 2×2
  // arrangement remembers its sizes when a third row comes and goes.
  const MIN_TRACK_PX = 120;
  const tracksKey = (): string => winKey(`otto_tile_tracks_${ws.currentId ?? 'scratch'}`);
  function loadTracks(): Record<string, Tracks> {
    try {
      return safeJsonParseObject<Record<string, Tracks>>(localStorage.getItem(tracksKey()), {});
    } catch {
      return {};
    }
  }
  let tracks = $state<Record<string, Tracks>>(loadTracks());
  $effect(() => {
    void ws.currentId;
    tracks = loadTracks();
  });
  const shapeKey = $derived(`${cols}x${rows}`);
  /** Tiles grouped into rows of `cols` (the last row may be shorter). */
  const tileRows = $derived.by(() => {
    const out: (typeof ordered)[] = [];
    for (let r = 0; r < rows; r++) out.push(ordered.slice(r * cols, (r + 1) * cols));
    return out;
  });
  /** The weights as rendered — the stored ones normalized to the live row
   *  lengths (see tileTracks.ts). */
  const rendered = $derived(liveTracks(tracks[shapeKey], tileRows.map((tiles) => tiles.length)));
  const rowFr = $derived(rendered.rows);
  const colFr = $derived(rendered.cols);
  const gridStyle = $derived(`grid-template-rows: ${rowFr.map((f) => `minmax(220px, ${f}fr)`).join(' 8px ')};`);
  const rowStyle = (r: number): string => `grid-template-columns: ${colFr[r].map((f) => `minmax(0, ${f}fr)`).join(' 8px ')};`;
  function saveTracks(): void {
    try {
      localStorage.setItem(tracksKey(), JSON.stringify(tracks));
    } catch {
      /* private mode */
    }
  }
  /** A fresh, editable copy of the RENDERED weights. Edits start here, never
   *  from the raw stored arrays (S14-302: a stale per-shape row was dropped
   *  as a length mismatch, so the divider would not move). */
  function currentTracks(): Tracks {
    return liveTracks(tracks[shapeKey], tileRows.map((tiles) => tiles.length));
  }
  let resizing = $state(false);
  /** One pair of neighbouring tracks measured for a drag: the pointer offset
   *  inside `span` (the two neighbours together) becomes their weight split. */
  interface PairDrag {
    start: number;
    span: number;
    total: number;
    rtl?: boolean;
    apply: (t: Tracks, first: number) => void;
  }
  function colPair(r: number, k: number): PairDrag | null {
    const grid = gridEl;
    if (!grid || k < 1 || k >= (colFr[r]?.length ?? 0)) return null;
    const a = grid.querySelector<HTMLElement>(`.tile-slot[data-row="${r}"][data-col="${k - 1}"]`);
    const b = grid.querySelector<HTMLElement>(`.tile-slot[data-row="${r}"][data-col="${k}"]`);
    if (!a || !b) return null;
    const ra = a.getBoundingClientRect();
    const rb = b.getBoundingClientRect();
    const rtl = getComputedStyle(grid).direction === 'rtl';
    const total = colFr[r][k - 1] + colFr[r][k];
    return {
      start: rtl ? ra.right : ra.left,
      span: rtl ? ra.right - rb.left : rb.right - ra.left,
      total,
      rtl,
      apply: (t, first) => {
        t.cols[r][k - 1] = first;
        t.cols[r][k] = total - first;
      },
    };
  }
  function rowPair(k: number): PairDrag | null {
    const grid = gridEl;
    if (!grid || k < 1 || k >= rowFr.length) return null;
    const a = grid.querySelector<HTMLElement>(`.trow[data-row="${k - 1}"]`);
    const b = grid.querySelector<HTMLElement>(`.trow[data-row="${k}"]`);
    if (!a || !b) return null;
    const ra = a.getBoundingClientRect();
    const rb = b.getBoundingClientRect();
    const total = rowFr[k - 1] + rowFr[k];
    return {
      start: ra.top,
      span: rb.bottom - ra.top,
      total,
      apply: (t, first) => {
        t.rows[k - 1] = first;
        t.rows[k] = total - first;
      },
    };
  }
  function splitOf(p: PairDrag, pos: number): number {
    const lo = Math.min(MIN_TRACK_PX, p.span / 2);
    const clamped = Math.min(p.span - lo, Math.max(lo, pos));
    return (clamped / p.span) * p.total;
  }
  let stopActiveDrag: (() => void) | null = null;
  onDestroy(() => {
    stopActiveDrag?.();
    stopActiveDrag = null;
  });
  /** Drag `col` (the divider after column k-1 in row r) and/or `row` (the
   *  divider after row k-1) — both at once from a tile's corner grip. */
  function startDrag(e: PointerEvent, col: PairDrag | null, row: PairDrag | null): void {
    if (e.button !== 0 || (!col && !row)) return;
    e.preventDefault();
    e.stopPropagation();
    stopActiveDrag?.();
    const shape = shapeKey;
    resizing = true;
    let raf = 0;
    let pendingEv: PointerEvent | null = null;
    const apply = (): void => {
      raf = 0;
      const ev = pendingEv;
      if (!ev || shapeKey !== shape) return;
      const t = currentTracks();
      if (col) col.apply(t, splitOf(col, col.rtl ? col.start - ev.clientX : ev.clientX - col.start));
      if (row) row.apply(t, splitOf(row, ev.clientY - row.start));
      tracks = { ...tracks, [shape]: t };
    };
    const move = (ev: PointerEvent): void => {
      pendingEv = ev;
      if (!raf) raf = requestAnimationFrame(apply);
    };
    const cleanup = (persist: boolean): void => {
      if (raf) { cancelAnimationFrame(raf); apply(); }
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
      window.removeEventListener('blur', cancel);
      if (stopActiveDrag === cancel) stopActiveDrag = null;
      resizing = false;
      if (persist) saveTracks();
    };
    const up = (): void => cleanup(true);
    const cancel = (): void => cleanup(false);
    stopActiveDrag = cancel;
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
    window.addEventListener('blur', cancel);
  }
  /** Double-click any divider or grip: every tile back to equal shares. */
  function resetTracks(): void {
    const { [shapeKey]: _gone, ...rest } = tracks;
    tracks = rest;
    saveTracks();
  }
  /** Keyboard resize on a focused divider: arrows nudge 5 % of the pair. */
  function trackKeydown(e: KeyboardEvent, col: PairDrag | null, row: PairDrag | null): void {
    const p = col ?? row;
    if (!p) return;
    const rtl = gridEl ? getComputedStyle(gridEl).direction === 'rtl' : false;
    const dec = col ? (rtl ? e.key === 'ArrowRight' : e.key === 'ArrowLeft') : e.key === 'ArrowUp';
    const inc = col ? (rtl ? e.key === 'ArrowLeft' : e.key === 'ArrowRight') : e.key === 'ArrowDown';
    if (!dec && !inc) return;
    e.preventDefault();
    const t = currentTracks();
    // Current first-track share, nudged and clamped to 10..90 % of the pair.
    const first = Math.min(p.total * 0.9, Math.max(p.total * 0.1, firstOf(t, col, row) + p.total * 0.05 * (inc ? 1 : -1)));
    p.apply(t, first);
    tracks = { ...tracks, [shapeKey]: t };
    saveTracks();
  }
  function firstOf(t: Tracks, col: PairDrag | null, row: PairDrag | null): number {
    // Recover the pair's current first weight by applying a probe: apply(first)
    // writes first + (total - first), so read it back from a scratch copy.
    const probe: Tracks = { rows: [...t.rows], cols: t.cols.map((c) => [...c]) };
    const p = (col ?? row)!;
    p.apply(probe, -1);
    // The slot written with -1 is the first track; its current value lives in t.
    for (let r = 0; r < probe.cols.length; r++) for (let k = 0; k < probe.cols[r].length; k++) if (probe.cols[r][k] === -1) return t.cols[r][k];
    for (let k = 0; k < probe.rows.length; k++) if (probe.rows[k] === -1) return t.rows[k];
    return p.total / 2;
  }

  // When a tile is maximized, show only it (zoomed in).
  const zoomedId = $derived(ws.maximizedId ? ws.activeSessionId ?? ws.maximizedId : null);
  const maxed = $derived(zoomedId ? ordered.find((s) => s.id === zoomedId) ?? null : null);
  $effect(() => {
    if (maxed && ws.maximizedId !== maxed.id) ws.maximizedId = maxed.id;
  });
  $effect(() => {
    onequalize?.(!maxed && ordered.length > 1 && tracks[shapeKey] ? resetTracks : undefined);
    return () => onequalize?.(undefined);
  });

  // ── Drag-to-reorder tiles ────────────────────────────────────────────────
  // Same HTML5 idiom as the tab bar: the SessionView header grip (or a
  // placeholder's own header) is the source, the tile slot is the target.
  let tileDragId = $state<string | null>(null);
  let tileDragOverId = $state<string | null>(null);

  function onTileDragStart(e: DragEvent, id: string): void {
    tileDragId = id;
    e.dataTransfer?.setData('text/plain', id);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
  }
  function onTileDragOver(e: DragEvent, id: string): void {
    if (!tileDragId || id === tileDragId) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    tileDragOverId = id;
  }
  function onTileDragLeave(id: string): void {
    if (tileDragOverId === id) tileDragOverId = null;
  }
  function onTileDrop(e: DragEvent, id: string): void {
    e.preventDefault();
    if (tileDragId && tileDragId !== id) {
      layout.moveTile(ordered.map((s) => s.id), tileDragId, id);
    }
    tileDragId = null;
    tileDragOverId = null;
  }
  function onTileDragEnd(): void {
    tileDragId = null;
    tileDragOverId = null;
  }

  // ── Live-tile bookkeeping ─────────────────────────────────────────────────
  // Set of session ids currently scrolled into the viewport (driven by the
  // IntersectionObserver below). Pre-seed with already-parked ids so returning
  // to a warm tiled view never waits an extra IntersectionObserver pass.
  let visible = $state(new Set<string>(untrack(() => ordered.filter((s) => !('thread' in s) && isTermParked(s.id)).map((s) => s.id))));
  // Tiles the user explicitly attached via "click to attach" — pinned live even
  // if scrolled off-screen, so a deliberate attach is never silently dropped.
  // Persisted per workspace so deliberate attaches survive view switches/reloads.
  const pinKey = (): string => winKey(`otto_tiled_pinned_${ws.currentId ?? ''}`);
  function loadPinned(): Set<string> {
    try {
      const arr = safeJsonParseArray<unknown>(localStorage.getItem(pinKey()), []);
      return new Set(arr.filter((v): v is string => typeof v === 'string'));
    } catch {
      return new Set();
    }
  }
  let pinned = $state(loadPinned());
  function savePinned(): void {
    try {
      localStorage.setItem(pinKey(), JSON.stringify([...pinned]));
    } catch {
      /* private mode */
    }
  }
  // Reload the pin set when the workspace changes.
  $effect(() => {
    void ws.currentId;
    pinned = loadPinned();
  });
  // Per-tile elements we observe for visibility.
  const tileEls = new Map<string, HTMLElement>();
  let observer: IntersectionObserver | null = null;

  // Grid scroll container — the IntersectionObserver root.
  let gridEl: HTMLElement | null = $state(null);

  function observeTile(node: HTMLElement, id: string) {
    tileEls.set(id, node);
    observer?.observe(node);
    return {
      destroy() {
        observer?.unobserve(node);
        tileEls.delete(id);
      },
    };
  }

  $effect(() => {
    // Observe the scroll container (the grid itself) as the viewport so we only
    // count tiles the user can actually see right now. Re-runs when gridEl binds
    // (it's null until the grid mounts).
    const root = gridEl;
    if (!root) return;
    const obs = new IntersectionObserver(
      (entries) => {
        const next = new Set(visible);
        for (const e of entries) {
          const id = (e.target as HTMLElement).dataset.tileId;
          if (!id) continue;
          if (e.isIntersecting) next.add(id);
          else next.delete(id);
        }
        visible = next;
      },
      { root, threshold: 0.01 },
    );
    observer = obs;
    for (const node of tileEls.values()) obs.observe(node);
    return () => {
      obs.disconnect();
      if (observer === obs) observer = null;
    };
  });

  // Drop pins/visibility for sessions that no longer exist so the sets don't
  // leak and stale ids never count against the live budget.
  $effect(() => {
    const ids = new Set(allOrdered.map((s) => s.id));
    let nextPinned: Set<string> | null = null;
    for (const id of pinned) {
      if (!ids.has(id)) {
        nextPinned ??= new Set(pinned);
        nextPinned.delete(id);
      }
    }
    if (nextPinned) {
      pinned = nextPinned;
      savePinned();
    }
    let nextVisible: Set<string> | null = null;
    for (const id of visible) {
      if (!ids.has(id)) {
        nextVisible ??= new Set(visible);
        nextVisible.delete(id);
      }
    }
    if (nextVisible) visible = nextVisible;
  });

  // One-directional tiled mount selection: Frame 0 mounts only the priority tile,
  // remaining live tiles hydrate one by one, and already-mounted visible tiles
  // stay mounted across exit until scrolled off or evicted (BUG-18, OBS-1).
  const tileMounts = createTiledMountState({
    getWorkspaceId: () => ws.currentId,
    getOrdered: () => ordered,
    getActiveId: () => ws.activeSessionId,
    getPinned: () => pinned,
    getVisible: () => visible,
    isThread: (s) => 'thread' in s,
    isInactive: (s) => !('thread' in s) && tileState(s).inactive,
    maxLive: MAX_LIVE_TILES,
    queueOpts: { isFast: isTermParked },
  });
  const liveIds = $derived(tileMounts.liveIds);
  const mountedIds = $derived(tileMounts.mountedIds);

  // True when the live budget is full and some visible tiles had to stay
  // placeholders — surfaced as a hint on those tiles.
  const atCapacity = $derived(liveIds.size >= MAX_LIVE_TILES);

  function attach(id: string): void {
    pinned.add(id);
    pinned = new Set(pinned);
    savePinned();
    ws.focusTile(id);
  }
  function unpinTile(id: string): void {
    if (!pinned.delete(id)) return;
    pinned = new Set(pinned);
    savePinned();
  }
  function openPlaceholderMenu(e: MouseEvent, id: string): void {
    e.preventDefault();
    ctxMenu.show(e, [
      { label: 'Attach terminal', icon: 'terminal', action: () => attach(id) },
      { label: 'Open on its own', icon: 'square', action: () => {
        ws.setViewMode('tabs');
        const other = ws.getSession(id) ? null : ws.getAnySession(id);
        if (other) void ws.openInWorkspace(other.workspace_id, id);
        else ws.openSession(id);
      } },
      { separator: true },
      { label: 'Archive', icon: 'archive', action: () => void ws.requestArchive(id) },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void ws.requestDeleteSession(id) },
    ]);
  }
  // ⌘⌥←/→/↑/↓ navigates focus across the tiled grid.
  $effect(() => {
    if (ordered.length < 2 || maxed) return;
    const onKey = (e: KeyboardEvent): void => {
      if (!(e.metaKey || e.ctrlKey) || !e.altKey || e.shiftKey) return;
      const dCol = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0;
      const dRow = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
      if (!dCol && !dRow) return;
      const idx = Math.max(0, ordered.findIndex((s) => s.id === ws.activeSessionId));
      const r = Math.floor(idx / cols);
      const c = idx % cols;
      const nr = Math.min(rows - 1, Math.max(0, r + dRow));
      const nc = Math.min((tileRows[nr]?.length ?? 1) - 1, Math.max(0, c + dCol));
      const next = tileRows[nr]?.[nc];
      if (!next || next.id === ws.activeSessionId) return;
      e.preventDefault();
      e.stopPropagation();
      ws.focusTile(next.id);
      gridEl?.querySelector<HTMLElement>(`.tile-slot[data-tile-id="${CSS.escape(next.id)}"]`)?.scrollIntoView({ block: 'nearest' });
    };
    window.addEventListener('keydown', onKey, { capture: true });
    return () => window.removeEventListener('keydown', onKey, { capture: true });
  });

  /** The shared session state (lib/status.ts) for a placeholder tile. */
  function tileState(s: SessionLike & { id: string }): SessionStateInfo {
    return sessionState(s, ws.statusMap[s.id], ws.needsYou[s.id] === true, { stale: events.state !== 'connected' });
  }
  /** Placeholder subline: only a session with no live PTY is "suspended" /
   *  "ended" — a running-but-over-budget/off-screen one is just not attached. */
  function placeholderHint(st: SessionStateInfo): string {
    return st.inactive ? (st.hint ?? st.label) : `${st.label} — not attached`;
  }
</script>

{#if allOrdered.length === 0}
  <div class="tiled-empty">
    <EmptyState
      icon="terminal"
      title="No active sessions"
      body="Start an agent or a shell (⌘T). In tiled view you’ll see every session at once."
      variant="page"
      actionIcon="plus"
      actionLabel="New session…"
      onaction={() => (ui.newSessionOpen = true)}
    />
  </div>
{:else if ordered.length === 0}
  <EmptyState variant="panel" icon="search" title="No tiles match" actionLabel="Clear filters" actionKind="secondary" onaction={clearFilters} />
{:else if maxed}
  <div class="tiled single">
    {#key maxed.id}
      {#if 'thread' in maxed}
        <LazyMount lazy={ThreadPane} what="the thread" variant="panel" props={{ threadId: maxed.id, focused: true, showClose: false, showZoom: true, onfocus: () => ws.openSession(maxed.id), onclose: () => ws.closeTab(maxed.id) }} />
      {:else}
        <SessionView
          sessionId={maxed.id}
          focused={true}
          showClose={false}
          showZoom={true}
          onfocus={() => ws.focusTile(maxed.id)}
          onclosepane={() => {}}
          onend={() => void ws.requestCloseTab(maxed.id)}
        />
      {/if}
    {/key}
  </div>
{:else}
  <div class="tiled" class:resizing bind:this={gridEl} style={gridStyle}>
    {#each tileRows as tiles, r (r)}
      {#if r > 0}
        <!-- Row divider: only these two rows move. 20px grab zone (6px into
             each neighbour), 2px line at rest. -->
        <div
          class="tgut r-gut"
          role="separator"
          aria-orientation="horizontal"
          aria-label="Resize rows (drag, arrow keys; double-click to equalise)"
          title="Drag to resize · double-click to equalise"
          style="grid-row: {2 * r};"
          data-testid="tile-divider-row"
          use:splitter={{ onkeydown: (e) => trackKeydown(e, null, rowPair(r)), onpointerdown: (e) => startDrag(e, null, rowPair(r)), ondblclick: resetTracks }}
        ></div>
      {/if}
      <div class="trow" data-row={r} style="grid-row: {2 * r + 1}; {rowStyle(r)}">
        {#each tiles as s, c (s.id)}
          {#if c > 0}
            <!-- Column divider INSIDE the row: only these two tiles move. -->
            <div
              class="tgut col"
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize tiles (drag, arrow keys; double-click to equalise)"
              title="Drag to resize · double-click to equalise"
              style="grid-column: {2 * c};"
              data-testid="tile-divider-col"
              use:splitter={{ onkeydown: (e) => trackKeydown(e, colPair(r, c), null), onpointerdown: (e) => startDrag(e, colPair(r, c), null), ondblclick: resetTracks }}
            ></div>
          {/if}
          <!-- A pointer drop target for tile reordering (presentation); the
               keyboard reorders through the pane menus. -->
          <div
            role="presentation"
            class="tile-slot"
            class:drag-over={tileDragOverId === s.id}
            data-tile-id={s.id}
            data-col={c}
            data-row={r}
            style="grid-column: {2 * c + 1};"
        use:observeTile={s.id}
        ondragover={(e) => onTileDragOver(e, s.id)}
        ondragleave={() => onTileDragLeave(s.id)}
        ondrop={(e) => onTileDrop(e, s.id)}
        ondragend={onTileDragEnd}
      >
        {#if 'thread' in s}
          <LazyMount lazy={ThreadPane} what="the thread" variant="panel" props={{ threadId: s.id, focused: ws.activeSessionId === s.id, showClose: false, showZoom: true, showGrip: ordered.length > 1, dragKey: s.id, ondragpane: (phase: 'start' | 'end') => (tileDragId = phase === 'start' ? s.id : null), onfocus: () => ws.openSession(s.id), onclose: () => ws.closeTab(s.id) }} />
        {:else if mountedIds.has(s.id)}
          <SessionView
            sessionId={s.id}
            focused={ws.activeSessionId === s.id}
            showClose={false}
            showZoom={true}
            showGrip={ordered.length > 1}
            scrollback={TILE_SCROLLBACK}
            resumeOnOpen={false}
            dragKey={s.id}
            onunpin={pinned.has(s.id) ? () => unpinTile(s.id) : undefined}
            ondragpane={(phase) => (tileDragId = phase === 'start' ? s.id : null)}
            onfocus={() => ws.focusTile(s.id)}
            fontFit={fontFit(s.id)}
            onclosepane={() => {}}
            onend={() => void ws.requestCloseTab(s.id)}
          />
        {:else}
          <!-- Lightweight placeholder: no terminal, no WebSocket, no resume. -->
          <button
            type="button"
            class="tile-placeholder"
            onclick={() => attach(s.id)}
            oncontextmenu={(e) => openPlaceholderMenu(e, s.id)}
            title="Attach this session (opens its live terminal) — right-click for options"
          >
            <span
              role="presentation"
              class="ph-head"
              draggable={ordered.length > 1}
              ondragstart={(e) => onTileDragStart(e, s.id)}
              ondragend={onTileDragEnd}
            >
              <StatusDot state={tileState(s)} />
              <span class="ph-title" title={s.title ?? s.id}>{s.title ?? s.id}</span>
              <PaneWorkspace id={s.workspace_id} />
              {#if s.last_active_at}<span class="ph-age">{rel(s.last_active_at, { compact: true, long: true })}</span>{/if}
              <Badge label={s.provider ?? '?'} />
            </span>
            <span class="ph-body">
              <Icon name="terminal" size={24} />
              {#if liveIds.has(s.id)}
                <span class="ph-cta">Opening terminal…</span>
                <span class="ph-hint">Click to focus now</span>
              {:else}
                <span class="ph-cta">Click to attach</span>
                {#if atCapacity}
                  <span class="ph-hint">Live tiles capped at {MAX_LIVE_TILES} to save memory</span>
                {:else}
                  <span class="ph-hint">{placeholderHint(tileState(s))}</span>
                {/if}
              {/if}
            </span>
          </button>
        {/if}
            <!-- Corner grip: drags this tile's width (vs the tile to its right)
                 and height (vs the row below) in one gesture, like a window. -->
            {#if c < tiles.length - 1 || r < tileRows.length - 1}
              <!-- Pointer-only resize shortcut (presentation); the dividers are the keyboard path. -->
              <div
                role="presentation"
                class="tile-corner"
                class:w={c < tiles.length - 1}
                class:h={r < tileRows.length - 1}
                title="Drag to resize this tile · double-click to equalise"
                data-testid="tile-corner"
                onpointerdown={(e) => startDrag(e, c < tiles.length - 1 ? colPair(r, c + 1) : null, r < tileRows.length - 1 ? rowPair(r + 1) : null)}
                ondblclick={resetTracks}
              ></div>
            {/if}
          </div>
        {/each}
      </div>
    {/each}
  </div>
{/if}

<style>
  .tiled { display: grid; grid-template-columns: minmax(0, 1fr); flex: 1 1 auto; min-height: 0; padding: 8px; overflow: auto; grid-auto-rows: minmax(220px, 1fr); }
  .trow { display: grid; min-width: 0; min-height: 0; }
  .trow > :global(*) { min-width: 0; min-height: 0; }
  .tiled.resizing { user-select: none; }
  .tiled.resizing :global(.pane), .tiled.resizing :global(.tile-placeholder) { pointer-events: none; }
  .tgut { position: relative; z-index: 8; min-width: 0; min-height: 0; }
  .tgut.col { cursor: col-resize; }
  .tgut.r-gut { cursor: row-resize; }
  .tgut::before { content: ''; position: absolute; inset: 0; }
  .tgut.col::before { inset: 0 -6px; }
  .tgut.r-gut::before { inset: -6px 0; }
  .tgut::after { content: ''; position: absolute; inset: 0; margin: auto; background: var(--separator); transition: background var(--dur-fast) ease-out; }
  .tgut.col::after { inline-size: 1px; }
  .tgut.r-gut::after { block-size: 1px; }
  .tgut:hover::after, .tgut:focus-visible::after { background: var(--accent-line-strong); }
  .tgut:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .tile-corner { position: absolute; inset-inline-end: 0; inset-block-end: 0; inline-size: 18px; block-size: 18px; z-index: 9; cursor: nwse-resize; touch-action: none; }
  :global(html[dir='rtl']) .tile-corner { cursor: nesw-resize; }
  .tile-corner.w:not(.h) { cursor: ew-resize; }
  .tile-corner.h:not(.w) { cursor: ns-resize; }
  .tile-corner::after { content: ''; position: absolute; inset-inline-end: 4px; inset-block-end: 4px; inline-size: 9px; block-size: 9px; border-inline-end: 1px solid var(--text-dim); border-block-end: 1px solid var(--text-dim); border-end-end-radius: 2px; opacity: 0.45; }
  .tile-slot:hover .tile-corner::after, .tile-corner:hover::after { opacity: 1; border-color: var(--accent); }
  .tiled.single { display: block; height: 100%; overflow: hidden; }
  .tiled-empty { height: 100%; }
  .tile-slot { position: relative; min-width: 0; min-height: 0; display: flex; border-radius: var(--radius-m); contain: style; }
  .tile-slot.drag-over { box-shadow: inset 0 0 0 2px var(--accent); }
  .tile-slot > :global(*) { flex: 1; min-width: 0; min-height: 0; }
  .tile-placeholder { display: flex; flex-direction: column; min-width: 0; min-height: 0; width: 100%; padding: 0; text-align: start; border: 1px solid var(--border); border-radius: var(--radius-m); overflow: hidden; background: var(--term-bg); color: var(--text); cursor: pointer; transition: border-color var(--dur-fast) ease-out; contain: layout style; }
  .tile-placeholder:hover { border-color: var(--accent-line-strong); }
  .ph-head { display: flex; align-items: center; gap: 8px; block-size: 30px; inline-size: 100%; padding-block: 0; padding-inline: 10px 8px; background: var(--surface); border-block-end: 1px solid var(--separator); flex-shrink: 0; }
  .ph-title { flex: 1; min-width: 0; font-size: var(--fs-m); font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .ph-age { font-size: var(--fs-xs); color: var(--text-dim); font-variant-numeric: tabular-nums; flex-shrink: 0; }
  .ph-body { flex: 1; min-height: 0; width: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 6px; color: var(--text-dim); }
  .ph-cta { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .ph-hint { font-size: var(--fs-xs); color: var(--text-dim); }
</style>
