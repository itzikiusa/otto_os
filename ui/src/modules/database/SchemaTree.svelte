<script lang="ts">
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { announce } from '../../lib/announce.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  // Lazy schema tree. The chevron controls expansion independently of the label.
  import { tick, untrack } from 'svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { database } from '../../lib/stores/database.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { api } from '../../lib/api/client';
  import type { DbNodeKind, ObjectHit, SchemaNode } from '../../lib/api/types';
  import { copyWithToast } from '../../lib/clipboard';
  import { quoteIdent } from '../../lib/database/sql-dialect'; import { INT_FMT } from '../../lib/dateFmt';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toastError } from '../../lib/toastError';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';

  const SearchPathLazy = lazyComponent(() => import('./SearchPath.svelte'));
  const RedisKeyFilterLazy = lazyComponent(() => import('./RedisKeyFilter.svelte'));
  function ambiguousLookup(engine: string | undefined, matches: ObjectHit[]) {
    return engine === 'postgres' && new Set(matches.map(h => h.name)).size < matches.length;
  }
  const TableDesignerLazy = lazyComponent(() => import('./TableDesigner.svelte'));
  /** "New table…": the database / schema the designer creates it in. */
  let newTableIn = $state<string | null>(null);
  /** The database / schema segment of a node path (`db:shop/…`, `schema:public`). */
  function schemaOf(node: SchemaNode): string | null {
    const seg = node.id.split('/').find((s) => s.startsWith('db:') || s.startsWith('schema:'));
    return seg ? seg.slice(seg.indexOf(':') + 1) : null;
  }

  // Top-level schema search / filter. Client-side, this only filters ROOT nodes
  // and already-cached subtrees — it can never find a table inside a schema you
  // have not opened. `searchObjects` (server-side, catalog-backed) is what makes
  // that possible; the scope picker chooses between them.
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => () => { if (searchTimer) clearTimeout(searchTimer); });

  // Redis has no object namespace to search — its key filter already covers it.
  const searchable = $derived(database.queryLanguage !== 'redis');
  const hits = $derived(database.objectSearchHits);
  const searchError = $derived(
    database.tree.objectSearchError &&
      database.tree.objectSearchErrorQuery === database.objectSearchQuery.trim()
      ? database.tree.objectSearchError
      : null,
  );

  /** Debounced server-side lookup — one request per pause, not per keystroke. */
  function onSearchInput(e: Event): void {
    const q = (e.currentTarget as HTMLInputElement).value;
    if (searchTimer) clearTimeout(searchTimer);
    if (!q.trim()) {
      // Abort any in-flight catalog search and clear stale hits/errors immediately.
      database.clearObjectSearch();
      database.objectSearchQuery = q;
      return;
    }
    database.objectSearchQuery = q;
    if (!searchable) return; // Redis: the client-side key filter already covers it
    searchTimer = setTimeout(() => {
      void database.searchObjects(q, database.activeDb ?? undefined);
    }, 220);
  }

  function treeOptions(e: MouseEvent): void {
    const items: MenuItem[] = [];
    if (searchable) {
      const pg = database.selectedConn?.kind === 'postgres';
      items.push(
        { label: 'Search this schema', checked: database.objectSearchScope === 'schema', action: () => setScope('schema') },
        { label: 'Search all schemas', checked: database.objectSearchScope === 'all', title: pg ? 'Postgres cannot cross databases — covers every schema in the connected database' : undefined, action: () => setScope('all') },
        { separator: true },
      );
    }
    if (database.capabilities?.sql === true) items.push({ label: database.selectedConn?.kind === 'postgres' ? 'New schema…' : 'New database…', action: () => void database.objects.databaseDdl(null) }, { separator: true });
    const at = database.selectedObjectPath;
    items.push({ label: 'Collapse all', action: () => (database.expanded = new Set()) }, { label: 'Locate open object', disabled: !at, action: () => at && void locate(at) }, { separator: true });
    items.push({
      label: 'Show row counts',
      checked: database.showCounts,
      title: 'Approximate row counts. Off by default — collecting the estimate is what makes expanding a large server slow.',
      action: () => database.setShowCounts(!database.showCounts),
    });
    ctxMenu.show(e, items);
  }
  function setScope(scope: 'schema' | 'all'): void {
    database.objectSearchScope = scope;
    if (database.objectSearchQuery.trim() && searchable) {
      void database.searchObjects(database.objectSearchQuery, database.activeDb ?? undefined);
    }
  }

  function clearSearch(): void {
    if (searchTimer) clearTimeout(searchTimer);
    database.clearObjectSearch();
  }

  /** Build the SchemaNode a hit stands for, so hits get the SAME context menu
   *  as a browsed node instead of silently swallowing right-click. */
  function hitNode(hit: ObjectHit): SchemaNode {
    return { id: hit.path, label: hit.name, kind: hit.kind, has_children: true };
  }

  /** Open a search hit exactly as a browsed node would open. */
  function openHit(hit: ObjectHit): void {
    onClick(hitNode(hit));
  }

  function openStructure(node: SchemaNode): void {
    const page = treeEl?.closest('.db-page');
    void database.openObject(node);
    // Tablet: hiding the tables pane gives the structure its room ("Show Tables" / ⌘B
    // bring it back); the schema stays mounted with its query and selection.
    const hide = viewport.isTablet && !pageNav.show ? pageNav.toggle : null;
    if (hide) hide(), void tick().then(() => page?.closest('.db-root')?.querySelector<HTMLButtonElement>('.db-conn-state .chip')?.focus());
  }

  // Node kinds that, when clicked, open the Structure view (vs. just expanding).
  const OBJECT_KINDS = new Set<DbNodeKind>(['table', 'view', 'procedure', 'function', 'collection', 'key']);

  const KIND_ICON: Partial<Record<DbNodeKind, IconName>> = {
    database: 'db', schema: 'db', table: 'grid', view: 'eye', procedure: 'procedure', function: 'function', column: 'dot',
    field: 'dot', index: 'key', collection: 'box', keyspace: 'folder', key_namespace: 'folder', key: 'key',
  };
  const iconFor = (kind: DbNodeKind): IconName => KIND_ICON[kind] ?? 'file';

  // Track failed child-loads inline; clear when switching connections so an
  // error for `public`/`db0` never bleeds onto another connection's schema.
  let failedNodes = $state<Map<string, string>>(new Map());
  let lazyCounts = $state.raw<Record<string, string>>({});
  let pins = $state.raw<SchemaNode[]>([]);
  $effect(() => { void database.selectedConnId; void database.schemaRoot; first = undefined; failedNodes = new Map(); lazyCounts = {}; pins = database.tree.loadPins(); });
  /** Open the path to the object shown in Structure, then focus its row. */
  async function locate(path: string): Promise<void> {
    if (!(await database.tree.reveal(path))) return;
    await tick();
    const i = flat.findIndex((r) => r.t === 'node' && r.node.id === path);
    if (i >= 0) void focusFlatNode(i);
  }
  $effect(() => { if (!database.showCounts) lazyCounts = {}; });
  async function expandNode(node: SchemaNode): Promise<void> {
    const root = database.schemaRoot;
    if (failedNodes.has(node.id)) {
      const next = new Map(failedNodes);
      next.delete(node.id);
      failedNodes = next;
    }
    await database.tree.expand(node, reason => {
      if (root === database.schemaRoot) failedNodes = new Map(failedNodes).set(node.id, reason);
    });
  }

  // Native click detail counts the pair without delaying single-click
  // expansion. Never transfer the second click to a reused connection row.
  let first: SchemaNode | undefined;
  function onClick(node: SchemaNode, clicks = 0): void {
    if (clicks === 2 && (node.kind === 'database' || node.kind === 'schema')) {
      if (first !== node || !database.schemaRoot.includes(node)) return;
      database.setActiveDb(node.label);
      // A fast failure on the first click must wait for explicit Retry.
      if (node.has_children && !database.isExpanded(node.id) && !failedNodes.has(node.id)) void expandNode(node);
      return;
    }
    first = clicks === 1 ? node : undefined;
    if (OBJECT_KINDS.has(node.kind)) {
      if (database.capabilities?.sql === true && (node.kind === 'table' || node.kind === 'view')) void database.objects.previewRows(node); else if (node.kind === 'collection') void database.findRows(node); else openStructure(node); // one click shows rows; structure: right-click / the header ⋯
    } else if (node.kind === 'keyspace') {
      // Redis keyspace navigation also scopes commands. SQL expansion does not.
      database.setActiveDb(node.id);
      if (node.has_children) void expandNode(node);
    } else if (node.has_children) {
      void expandNode(node);
    }
  }

  function explain(node: SchemaNode): void {
    void database.explainWithAgent(
      `Database object: ${node.label} (${node.kind})\nPath: ${node.id}`,
      `Explain this ${node.kind} and how it is typically used.`,
      `Explain ${node.label}`,
    );
  }

  async function copyName(node: SchemaNode): Promise<void> {
    await copyWithToast(node.label, 'Name');
  }

  /** Extract qualified `schema.name` (or `db.name`) from a node path. */
  function qualifiedNameOf(node: SchemaNode): string | null {
    const prefix = schemaOf(node);
    return prefix ? `${prefix}.${node.label}` : null;
  }

  function quotedSqlTarget(node: SchemaNode): string {
    const engine = database.capabilities?.engine ?? null;
    const prefix = schemaOf(node);
    return prefix ? `${quoteIdent(engine, prefix)}.${quoteIdent(engine, node.label)}` : quoteIdent(engine, node.label);
  }

  function countRows(node: SchemaNode): void {
    if (node.kind === 'collection') {
      void database.openInNewTab(`db.${node.label}.countDocuments({})`, { run: true, name: `COUNT ${node.label}` });
      return;
    }
    const target = quotedSqlTarget(node);
    void database.openInNewTab(`SELECT COUNT(*) AS row_count FROM ${target};`, { run: true, name: `COUNT ${node.label}` });
  }

  function redisTypeTone(detail: string | undefined): string {
    const t = (detail ?? '').trim().toLowerCase().split(/\s+/)[0] ?? '';
    if (t === 'string') return 'is-info';
    if (t === 'hash' || t === 'json' || t === 'rejson-rl') return 'is-accent';
    if (t === 'list' || t === 'stream') return 'is-ok';
    if (t === 'set' || t === 'zset') return 'is-warn';
    return '';
  }

  // Pretty number for the "Select Rows (Limit N)" label.
  const fmtNum = (n: number): string => INT_FMT.format(n);

  // The filter the TREE applies. The box (and the debounced server search)
  // follow every keystroke, but walking every cached subtree per key is what
  // made typing lag with thousands of cached nodes: past FILTER_DEBOUNCE_NODES
  // the client-side filter applies once typing pauses.
  const FILTER_DEBOUNCE_NODES = 2000;
  const FILTER_DEBOUNCE_MS = 150;
  let treeFilterQ = $state('');
  function cachedNodeCount(): number {
    let n = database.schemaRoot.length;
    for (const kids of database.childrenCache.values()) n += kids.length;
    return n;
  }
  $effect(() => {
    const q = database.objectSearchQuery.trim().toLowerCase();
    if (!q || untrack(cachedNodeCount) <= FILTER_DEBOUNCE_NODES) {
      treeFilterQ = q;
      return;
    }
    const timer = setTimeout(() => (treeFilterQ = q), FILTER_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  });

  // Single-pass bottom-up matched-ID index: O(N) once per filter change, O(1)
  // per node check during tree flatten (eliminates O(N²) recursive scans).
  const matchedIds = $derived.by<Set<string> | null>(() => {
    const q = treeFilterQ;
    if (!q) return null;
    const matched = new Set<string>();
    const visit = (node: SchemaNode): boolean => {
      let hit = node.label.toLowerCase().includes(q);
      const kids = database.childrenOf(node.id);
      if (kids) {
        for (const k of kids) {
          if (visit(k)) hit = true;
        }
      }
      if (hit) matched.add(node.id);
      return hit;
    };
    for (const root of database.schemaRoot) visit(root);
    return matched;
  });

  const filteredRoot = $derived.by(() => {
    const m = matchedIds;
    if (!m) return database.schemaRoot;
    return database.schemaRoot.filter((n) => m.has(n.id));
  });

  /** Children a node actually renders: pruned by the filter (keeping ancestors
   *  of matches; a node whose own name matched shows its whole subtree). */
  function visibleChildren(node: SchemaNode, children: SchemaNode[]): SchemaNode[] {
    const q = treeFilterQ;
    const m = matchedIds;
    if (!q || !m || node.label.toLowerCase().includes(q)) return children;
    return children.filter((k) => m.has(k.id));
  }

  /** Cap flattened children per node; a tail row reports how many were held
   *  back. The tree is windowed (only rows in view mount), so the cap only
   *  bounds the flat list — it was 1,000, which hid tables 1,001+ of a big
   *  schema behind "refine filter" for no DOM benefit. */
  const CHILD_CAP = 20_000;

  // ── Flattened, windowed rows ────────────────────────────────────────────
  // The visible tree (roots, then each OPEN node's filtered children, depth
  // first) as one flat list. Past WINDOW_MIN rows only the slice in view of
  // the sidebar's scroller (+ overscan) is mounted, between two spacers — a
  // few open 1,000-table schemas were ~8 DOM nodes and 2–3 Icons per row.
  // Every row is ROW_H tall in that mode (`.node` already is). A Redis
  // keyspace's inline key filter isn't fixed-height, so a tree showing one
  // renders unwindowed (Redis key lists are capped server-side anyway).
  // One member per node-bearing tag: a shared `t: 'node' | 'failed' | 'redis'`
  // member never narrows away in the template's {:else} chain.
  type NodeRow<T extends string> = { t: T; node: SchemaNode; depth: number; key: string };
  // `pos` / `size`: the node's 1-based place among its siblings and their
  // count, for aria-posinset / aria-setsize — the flat, windowed list carries
  // no DOM nesting a screen reader could derive the hierarchy from.
  type FlatRow =
    | (NodeRow<'node'> & { pos: number; size: number })
    | NodeRow<'failed'>
    | NodeRow<'redis'>
    | { t: 'empty'; depth: number; text: string; key: string }
    | { t: 'more'; depth: number; shown: number; key: string };
  const flat = $derived.by<FlatRow[]>(() => {
    const out: FlatRow[] = [];
    const walk = (node: SchemaNode, depth: number, pos: number, size: number): void => {
      out.push({ t: 'node', node, depth, key: node.id, pos, size });
      const open = database.isExpanded(node.id);
      if (!open) {
        if (failedNodes.has(node.id)) out.push({ t: 'failed', node, depth, key: `failed:${node.id}` });
        return;
      }
      if (node.kind === 'keyspace') out.push({ t: 'redis', node, depth, key: `redis:${node.id}` });
      const children = database.childrenOf(node.id);
      if (!children) return;
      const shown = visibleChildren(node, children);
      if (shown.length === 0) {
        const text = treeFilterQ && children.length > 0 ? 'no match' : 'empty';
        out.push({ t: 'empty', depth, text, key: `empty:${node.id}` });
      }
      const kids = shown.length > CHILD_CAP ? shown.slice(0, CHILD_CAP) : shown;
      kids.forEach((child, i) => walk(child, depth + 1, i + 1, shown.length));
      if (shown.length > CHILD_CAP) out.push({ t: 'more', depth, shown: shown.length, key: `more:${node.id}` });
    };
    filteredRoot.forEach((n, i) => walk(n, 0, i + 1, filteredRoot.length));
    return out;
  });

  const ROW_H = 25; // == .node height
  const WINDOW_MIN = 400;
  const OVERSCAN = 20;
  const windowed = $derived(flat.length > WINDOW_MIN && !flat.some((r) => r.t === 'redis'));
  // The shared outer-scroller window (lib/listWindow): it follows the sidebar
  // body's scroll and size, measures the `.node` pitch, and sizes the spacers.
  const lw = new ListWindow('.node', { min: WINDOW_MIN, overscan: OVERSCAN, rowH: ROW_H });
  const win = $derived(windowed ? lw.range(flat.length) : { start: 0, end: flat.length, top: 0, bottom: 0 });
  const visibleFlat = $derived(windowed ? flat.slice(win.start, win.end) : flat);

  // ── Keyboard navigation (roving focus over the full flat tree, revealing
  // off-window rows when virtualized) ────────────────────────────────────────
  let treeEl = $state<HTMLElement | null>(null);
  function nodeRowSelector(nodeId: string): string {
    const escaped =
      typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
        ? CSS.escape(nodeId)
        : nodeId.replace(/["\\]/g, '\\$&');
    return `[role="treeitem"][data-node-id="${escaped}"]`;
  }
  function findAdjacentNodeIdx(from: number, dir: 1 | -1): number {
    for (let i = from + dir; i >= 0 && i < flat.length; i += dir) {
      if (flat[i].t === 'node') return i;
    }
    return -1;
  }
  async function focusFlatNode(flatIdx: number): Promise<void> {
    const row = flat[flatIdx];
    if (!row || row.t !== 'node') return;
    const sel = nodeRowSelector(row.node.id);
    const existing = treeEl?.querySelector<HTMLElement>(sel);
    if (existing) {
      existing.focus();
      return;
    }
    if (windowed) {
      lw.reveal(flatIdx);
      lw.refresh();
      await new Promise<void>((r) => requestAnimationFrame(() => r()));
      await tick();
      const mounted = treeEl?.querySelector<HTMLElement>(sel);
      if (mounted) {
        mounted.focus();
        return;
      }
      // Fallback for synthetic/headless viewports where scroll doesn't move rect.
      lw.rel = Math.max(0, flatIdx * lw.rowH - lw.viewH / 2);
      await tick();
    }
    treeEl?.querySelector<HTMLElement>(sel)?.focus();
  }
  function onTreeKey(e: KeyboardEvent): void {
    // Keys typed in the Redis key filter, or pressed on a failed row's Retry,
    // belong to that control: ↑/↓ must move the caret, not jump to the top.
    if ((e.target as HTMLElement | null)?.closest('input, textarea, select, button:not(.node-label)')) return;
    if (flat.length === 0) return;
    // Focus usually sits on a row's inner label button (a click, or a
    // programmatic focus), not the treeitem itself: resolve it to its row, or
    // ↑/↓ restarted at the top and ←/→/Enter did nothing.
    const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const row = active?.closest<HTMLElement>('[role="treeitem"]') ?? null;
    const curId = row?.dataset.nodeId;
    const curFlatIdx = curId ? flat.findIndex((r) => r.t === 'node' && r.node.id === curId) : -1;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const nextIdx =
        curFlatIdx < 0
          ? findAdjacentNodeIdx(-1, 1)
          : findAdjacentNodeIdx(curFlatIdx, e.key === 'ArrowDown' ? 1 : -1);
      if (nextIdx >= 0) void focusFlatNode(nextIdx);
      return;
    }
    if (e.key === 'Home' || e.key === 'End') {
      e.preventDefault();
      const targetIdx = e.key === 'Home' ? findAdjacentNodeIdx(-1, 1) : findAdjacentNodeIdx(flat.length, -1);
      if (targetIdx >= 0) void focusFlatNode(targetIdx);
      return;
    }
    if (curFlatIdx < 0) return;
    const curRow = flat[curFlatIdx];
    if (curRow.t !== 'node') return;
    const node = curRow.node;
    const open = database.isExpanded(node.id);
    if (e.key === 'ArrowRight') {
      e.preventDefault();
      if (node.has_children && !open) void expandNode(node);
      else if (open) {
        const nextIdx = findAdjacentNodeIdx(curFlatIdx, 1);
        if (nextIdx >= 0) {
          const nextRow = flat[nextIdx];
          if (nextRow.t === 'node' && nextRow.depth > curRow.depth) void focusFlatNode(nextIdx);
        }
      }
      return;
    }
    if (e.key === 'ArrowLeft') {
      e.preventDefault();
      if (node.has_children && open) {
        void expandNode(node); // collapse
        return;
      }
      // Collapsed / leaf → jump to the parent (the previous shallower row),
      // scrolling it into view if it sits outside the virtualized window.
      for (let i = curFlatIdx - 1; i >= 0; i--) {
        const r = flat[i];
        if (r.t === 'node' && r.depth < curRow.depth) {
          void focusFlatNode(i);
          return;
        }
      }
      return;
    }
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      onClick(node);
      return;
    }
    // Keyboard path to the same context menu as right-click.
    if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
      e.preventDefault();
      showMenu(e, node);
    }
  }

  /** C-294: pick a type, name the key, review its command in a new tab. */
  function newKeyMenu(e: MouseEvent | KeyboardEvent, node: SchemaNode): void {
    const pick = async (type: 'string' | 'hash' | 'list' | 'set' | 'zset', label: string): Promise<void> => {
      const id = database.selectedConnId, epoch = database.accessEpoch;
      const key = (await confirmer.promptText('Key name', { title: `New ${label} key`, confirmLabel: 'Create' }))?.trim();
      if (!key) return;
      const current = () => database.selectedConnId === id && database.accessEpoch === epoch;
      const editor = await import('./edit-redis').catch(e => {
        if (current()) toastError('Couldn’t load the key editor', e);
        return null;
      });
      if (!editor || !current()) return;
      const cmd = editor.newKeyCommand(type, key);
      if (cmd) void database.openInNewTab(cmd, { name: 'New key', node: node.id });
    };
    const types = [['string', 'String'], ['hash', 'Hash'], ['list', 'List'], ['set', 'Set'], ['zset', 'Sorted set']] as const;
    setTimeout(() => ctxMenu.show(e, types.map(([t, label]) => ({ label, action: () => void pick(t, label.toLowerCase()) }))));
  }
  function showMenu(e: MouseEvent | KeyboardEvent, node: SchemaNode): void {
    const isObject = OBJECT_KINDS.has(node.kind);
    const isSqlTable =
      database.capabilities?.sql === true && (node.kind === 'table' || node.kind === 'view');
    // Stored procedure / function — SQL routines that carry a SHOW CREATE DDL.
    const isSqlRoutine =
      database.capabilities?.sql === true &&
      (node.kind === 'procedure' || node.kind === 'function');
    const isMongoCollection = node.kind === 'collection';
    const items = [];
    if (node.kind === 'database' || node.kind === 'schema') {
      const owner = database.selectedConnId, active = database.activeDb === node.label;
      items.push({ label: active ? 'Clear active ' + node.kind : 'Use for queries', icon: 'db', action: () => {
        if (database.selectedConnId === owner) database.setActiveDb(active ? null : node.label);
      } }, { separator: true });
    }
    // SQL database / schema / Tables folder: start a new table in it.
    const newIn = database.capabilities?.sql === true && (node.kind === 'database' || node.kind === 'schema' || node.id.endsWith('/folder:tables')) ? schemaOf(node) : null;
    if (newIn) items.push({ label: 'New table…', icon: 'plus', action: () => (newTableIn = newIn) });
    if (newIn && node.kind !== 'folder') items.push({ label: `Drop ${node.kind}…`, icon: 'trash', danger: true, action: () => void database.objects.databaseDdl(newIn) });
    if (newIn) items.push({ separator: true });
    // Redis keyspace (db0/db1/…): the active DB commands run against.
    if (node.kind === 'keyspace' && database.activeDb !== node.id) items.push({ label: 'Use for queries', icon: 'db', action: () => database.setActiveDb(node.id) });
    if (node.kind === 'keyspace') items.push({ label: 'New key…', icon: 'plus', action: () => newKeyMenu(e, node) }, { separator: true });
    // Redis key: read its value with the TYPE-correct command (GET only works on
    // strings; a hash needs HGETALL, a list LRANGE, …). This is the reliable way
    // to query a key — no guessing the command or retyping the full key name.
    if (node.kind === 'key') {
      const verb = database.redisReadCommand(node.detail, '').trim().split(' ')[0];
      items.push({
        label: `Get value (${verb})`,
        icon: 'play',
        action: () => void database.getRedisValue(node, { run: true }),
      });
      items.push({
        label: 'Send to editor',
        icon: 'send',
        action: () => void database.getRedisValue(node, { run: false }),
      });
      items.push({
        label: 'Check TTL',
        icon: 'clock',
        action: () => void database.openInNewTab(`TTL ${database.objects.redisArg(node.label)}`, { run: true, name: `TTL ${node.label}` }),
      });
      items.push({
        label: 'Set TTL…',
        icon: 'clock',
        action: () => void database.objects.redisSetTtl(node),
      });
      items.push({ separator: true });
      items.push({
        label: 'Delete key…',
        icon: 'trash',
        danger: true,
        // Opens in the editor without running, so the user reviews it (and prod confirms).
        action: () => void database.openInNewTab(`DEL ${database.objects.redisArg(node.label)}`, { name: `DEL ${node.label}` }),
      });
      items.push({ separator: true });
    }
    // Workbench-style data actions for SQL tables/views.
    if (isSqlTable) {
      items.push({
        label: `Select Rows (Limit ${fmtNum(database.rowLimit)})`,
        icon: 'play',
        action: () => void database.selectRows(node),
      });
      items.push({
        label: 'Count rows (COUNT(*))',
        icon: 'sigma',
        action: () => countRows(node),
      });
      items.push({
        label: 'Send to SQL Editor',
        icon: 'send',
        action: () => void database.sendSelectToEditor(node),
      });
      // Import a local file (CSV/TSV/NDJSON/JSON) into this table, prefilling its
      // name. Routes through the same guarded write path as a query.
      if (node.kind === 'table') {
        items.push({ label: 'Import into…', icon: 'arrowDown', action: () => database.openImportDialog(node) });
        // Opens the table and its "Add row" form (fields from the schema).
        items.push({ label: 'Insert row…', icon: 'plus', action: () => void database.objects.insertRowInto(node) });
        items.push({ label: 'Duplicate…', icon: 'copy', action: () => void database.objects.duplicateTable(node) });
      }
      items.push({ label: 'Rename…', icon: 'edit', action: () => void database.objects.renameObject(node) });
      items.push({ label: pins.some((p) => p.id === node.id) ? 'Unpin' : 'Pin to top', icon: 'pin', action: () => (pins = database.tree.togglePin(node)) });
      items.push({ separator: true });
    }
    // Data actions for Mongo collections: find({}) capped at the row limit.
    if (isMongoCollection) {
      items.push({
        label: `Find Rows (Limit ${fmtNum(database.rowLimit)})`,
        icon: 'play',
        action: () => void database.findRows(node),
      });
      items.push({
        label: 'Count documents',
        icon: 'sigma',
        action: () => countRows(node),
      });
      items.push({
        label: 'Send to Editor',
        icon: 'send',
        action: () => void database.sendFindToEditor(node),
      });
      // Import a local file into this collection (insertMany batches through the
      // same guarded write path), prefilling its name — parity with SQL tables.
      items.push({ label: 'Import into…', icon: 'arrowDown', action: () => database.openImportDialog(node) });
      items.push({ label: 'Insert document…', icon: 'plus', action: () => void database.objects.insertRowInto(node) });
      items.push({ separator: true });
    }
    if (isObject) {
      items.push({ label: 'Open structure', icon: 'eye', action: () => openStructure(node) });
    }
    items.push({ label: 'Explain with agent', icon: 'zap', action: () => explain(node) });
    items.push({ separator: true });
    items.push({ label: 'Copy name', icon: 'file', action: () => void copyName(node) });
    const qualified = qualifiedNameOf(node);
    if (qualified && (isSqlTable || isSqlRoutine || isMongoCollection)) {
      items.push({ label: 'Copy qualified name', icon: 'copy', action: () => void copyWithToast(qualified, 'Qualified name') });
    }
    // CREATE statement (DDL) — SQL tables/views AND stored procedures/functions
    // (MySQL + ClickHouse via SHOW CREATE TABLE/VIEW/PROCEDURE/FUNCTION);
    // Mongo/Redis have no DDL.
    if (isSqlTable || isSqlRoutine) {
      items.push({
        label: 'Copy create statement',
        icon: 'file',
        action: () => void database.copyCreateStatement(node),
      });
    }
    if (node.has_children) {
      items.push({ label: 'Refresh', icon: 'refresh', action: () => void database.refreshNode(node) });
    }
    // Destructive SQL actions — pre-fill a tab (NOT auto-run); user reviews + runs.
    if (isSqlTable) {
      items.push({ separator: true });
      if (node.kind === 'table') {
        items.push({
          label: 'Truncate Table…',
          icon: 'trash',
          danger: true,
          action: () => void database.truncateTable(node),
        });
      }
      items.push({
        label: node.kind === 'view' ? 'Drop View…' : 'Drop Table…',
        icon: 'trash',
        danger: true,
        action: () => void database.dropObject(node),
      });
    }
    ctxMenu.show(e, items);
  }
  $effect(() => {
    const st = database.activeConnStatus;
    if (st?.phase === 'error') announce(`Couldn’t connect. ${st.error ?? ''}`.trim(), { assertive: true });
  });
  $effect(() => { if (database.schemaLoading || database.activeConnStatus?.phase === 'connecting') announce('Loading schema…'); });
  $effect(() => { if (database.objectSearching) announce('Searching…'); });
  // Lazily fetch MongoDB collection counts ONLY for visible windowed rows.
  let countAc: AbortController | null = null;
  $effect(() => {
    const connId = database.selectedConnId;
    if (!connId || !database.showCounts || database.queryLanguage !== 'mongo') return;
    const byDb = new Map<string, string[]>();
    for (const row of visibleFlat) {
      if (row.t !== 'node' || row.node.kind !== 'collection') continue;
      if (row.node.detail || row.node.id in lazyCounts) continue;
      const slash = row.node.id.indexOf('/coll:');
      if (slash <= 0) continue;
      const dbPath = row.node.id.slice(0, slash);
      const list = byDb.get(dbPath) ?? [];
      list.push(row.node.label);
      byDb.set(dbPath, list);
    }
    if (byDb.size === 0) return;
    const t = setTimeout(() => {
      countAc?.abort();
      const ac = (countAc = new AbortController());
      for (const [dbPath, labels] of byDb) {
        void api
          .post<{ counts: { label: string; detail: string }[] }>(
            `/connections/${connId}/db/schema/counts`,
            { path: dbPath, labels: labels.slice(0, 64) },
            ac.signal,
          )
          .then((res) => {
            if (ac.signal.aborted || !res?.counts?.length) return;
            const patch: Record<string, string> = {};
            for (const c of res.counts) patch[`${dbPath}/coll:${c.label}`] = c.detail;
            lazyCounts = { ...lazyCounts, ...patch };
          })
          .catch(() => {});
      }
    }, 80);
    return () => { clearTimeout(t); countAc?.abort(); };
  });
</script>
<!-- The search / scope / counts controls and the search-hit list sit OUTSIDE
     the role="tree" element: a tree may own only treeitems (one roving-tabindex
     widget, entered with Tab, walked with the arrows). -->
<div class="schema-tree" bind:this={treeEl}>
  {#if !database.schemaLoading && database.schemaRoot.length > 0}
    <div class="tree-search">
      <div class="side-search">
      <Icon name="search" size={14} />
      <input dir="auto"
        class="tree-search-input"
        type="text"
        value={database.objectSearchQuery}
        oninput={onSearchInput}
        placeholder={searchable ? (database.objectSearchScope === 'all' ? 'Find a table in all schemas…' : 'Find a table…') : 'Filter schema…'}
        onkeydown={(e) => {
          if (e.key === 'Escape') {
            e.preventDefault();
            clearSearch();
          }
        }}
        spellcheck="false"
        aria-label="Find an object"
      />
      {#if database.objectSearchQuery || hits !== null || searchError !== null}
        <button class="tree-search-clear" onclick={clearSearch} aria-label="Clear filter" title="Clear filter">
          <Icon name="x" size={12} />
        </button>
      {/if}
      <!-- Search scope + row counts: one options menu, not a second row. -->
      <button class="tree-search-clear" class:on={database.showCounts || database.objectSearchScope === 'all'} onclick={treeOptions} aria-haspopup="menu" aria-label="Schema tree options" title="Options — search scope, row counts" data-testid="schema-tree-options">
        <Icon name="filter" size={12} />
      </button>
      </div>
    </div>
  {/if}
  {#if pins.length && hits === null && database.schemaRoot.length > 0}
    <div role="group" aria-label="Pinned tables">{#each pins as p (p.id)}<button class="hit" onclick={() => onClick(p)} oncontextmenu={(e) => { e.preventDefault(); showMenu(e, p); }}><Icon name="pin" size={12} /><span class="hit-name">{p.label}</span><span class="hit-schema">{schemaOf(p)}</span></button>{/each}</div>
  {/if}
  {#if database.schemaLoading || database.activeConnStatus?.phase === 'connecting'}
    <div class="tree-loading">
      <span class="spinner" style="--spinner-size: 13px" aria-hidden="true"></span>
      Loading schema…
    </div>
  {:else if database.activeConnStatus?.phase === 'error'}
    <!-- The header says why and offers Retry; the tree does not repeat it. -->
    <div class="tree-empty">No tables while it can’t connect.</div>
  {:else if database.schemaRoot.length === 0}
    <div class="tree-empty">No objects. Test the connection or refresh.</div>
  {:else if searchError}
    <div class="tree-search-err">
      <LoadState
        variant="compact"
        what="schema search"
        error={searchError}
        empty
        onretry={() => void database.searchObjects(database.objectSearchQuery, database.activeDb ?? undefined)}
      />
    </div>
  {:else if hits !== null}
    <!-- Server-side results: a flat list, each hit labelled with its schema so
         you can tell two same-named tables apart. -->
    {#if database.objectSearching && hits.length === 0}
      <div class="tree-loading"><span class="spinner" style="--spinner-size: 13px" aria-hidden="true"></span><span>Searching…</span></div>
    {:else if hits.length === 0}
      <div class="tree-empty tree-empty-wrap">
        <span>No object matching “{database.objectSearchQuery}”{database.objectSearchScope === 'schema' ? ' in this schema.' : '.'}</span>
        {#if database.objectSearchScope === 'schema'}
          <button type="button" class="link-btn" onclick={() => setScope('all')}>Search all schemas</button>
        {/if}
      </div>
    {:else}
      <div class="hit-head">
        <button class="back-btn" onclick={clearSearch} title="Back to the schema tree (Esc)">
          <Icon name="chevronLeft" size={12} />Tree
        </button>
        <span>
          {hits.length}{database.objectSearchTruncated ? '+' : ''} match{hits.length === 1
            ? ''
            : 'es'}
          {#if database.objectSearchScope === 'all' && database.objectSearchScanned > 0}
            <span class="hit-scan"
              >· {database.objectSearchScanned}
              {database.objectSearchScanned === 1 ? 'schema' : 'schemas'} scanned</span
            >
          {/if}
        </span>
      </div>
      {#if ambiguousLookup(database.selectedConn?.kind, hits)}
        <LazyMount lazy={SearchPathLazy} what="the search path" quiet />
      {/if}
      {#each hits as hit (hit.path)}
        <button use:rowMenu
          class="hit"
          class:selected={database.selectedObjectPath === hit.path}
          aria-current={database.selectedObjectPath === hit.path ? 'true' : undefined}
          data-node-id={hit.path}
          onclick={() => openHit(hit)}
          oncontextmenu={(e) => showMenu(e, hitNode(hit))}
          title={hit.path}
        >
          <span class="node-icon {hit.kind}"><Icon name={iconFor(hit.kind)} size={12} /></span>
          <span class="hit-name">{hit.name}</span>
          <span class="hit-schema">{hit.schema}</span>
        </button>
      {/each}
      {#if database.objectSearchTruncated}
        <div class="tree-empty">More matches exist — narrow the search.</div>
      {/if}
    {/if}
  {:else if filteredRoot.length === 0}
    <div class="tree-empty">No match for "{database.objectSearchQuery}".</div>
  {:else}
    <div class="tree-rows" role="tree" aria-label="Schema" tabindex="0" {@attach lw.attach} onkeydown={onTreeKey}>
      {#if win.top > 0}
        <div class="tree-pad" style="height: {win.top}px" aria-hidden="true"></div>
      {/if}
      {#each visibleFlat as row (row.key)}
        {#if row.t === 'node'}
          {@render nodeRow(row.node, row.depth, row.pos, row.size)}
        {:else if row.t === 'failed'}
          <div class="node-failed" role="group" aria-label="{row.node.label}: couldn’t load" class:fixed-h={windowed} style="padding-inline-start: {(row.depth + 1) * 13 + 18}px">
            <Icon name="x" size={12} />
            <span class="ellipsis" title={failedNodes.get(row.node.id)}>{failedNodes.get(row.node.id)}</span>
            <button class="node-failed-retry" onclick={() => expandNode(row.node)}>retry</button>
          </div>
        {:else if row.t === 'redis'}
          <LazyMount lazy={RedisKeyFilterLazy} what="the key filter" quiet props={{ node: row.node, depth: row.depth }} />
        {:else if row.t === 'empty'}
          <div class="node-empty" role="group" class:fixed-h={windowed} style="padding-inline-start: {(row.depth + 1) * 13 + 18}px">
            {row.text}
          </div>
        {:else if row.t === 'more'}
          <div class="node-more" role="group" class:fixed-h={windowed} style="padding-inline-start: {(row.depth + 1) * 13 + 18}px">
            showing {INT_FMT.format(CHILD_CAP)} of {INT_FMT.format(row.shown)} — refine filter
          </div>
        {/if}
      {/each}
      {#if win.bottom > 0}
        <div class="tree-pad" style="height: {win.bottom}px" aria-hidden="true"></div>
      {/if}
    </div>
  {/if}
</div>
{#snippet nodeRow(node: SchemaNode, depth: number, pos: number, size: number)}
  {@const scope = node.kind === 'database' || node.kind === 'schema'}
  {@const open = database.isExpanded(node.id)}
  {@const selected = database.selectedObjectPath === node.id}
  {@const detail = node.detail ?? lazyCounts[node.id]}
  <div use:rowMenu
    class="node"
    class:selected
    class:active-db={(scope && node.label === database.activeDb) ||
      (node.kind === 'keyspace' && node.id === database.activeDb)}
    style="padding-inline-start: {depth * 13 + 4}px"
    role="treeitem"
    tabindex="-1"
    aria-level={depth + 1}
    aria-posinset={pos}
    aria-setsize={size}
    aria-expanded={node.has_children ? open : undefined}
    aria-selected={selected}
    data-node-id={node.id}
    data-depth={depth}
    oncontextmenu={(e) => showMenu(e, node)}
  >
    {#if node.has_children}
      <button class="caret" tabindex="-1" onclick={() => expandNode(node)} aria-label={open ? `Collapse ${node.label}` : `Expand ${node.label}`}>
        {#if database.isLoadingNode(node.id)}
          <span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span>
        {:else}
          <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
        {/if}
      </button>
    {:else}
      <span class="caret-spacer"></span>
    {/if}
    <span class="node-icon {node.kind}"><Icon name={iconFor(node.kind)} size={12} /></span>
    <!-- tabindex -1: the treeitem is the one Tab stop (Enter on it opens). -->
    <button
      class="node-label"
      tabindex="-1"
      onclick={e => onClick(node, e.detail)}
      title={scope ? node.label + ' — Double-click to use for queries' : detail ? `${node.label} — ${detail}` : node.label}
    >
      <span class="nl-text ellipsis">{node.label}</span>
      {#if detail && node.kind === 'key'}
        <span class="redis-type-chip {redisTypeTone(detail)}">{detail}</span>
      {:else if detail}
        <span class="nl-detail ellipsis">{detail}</span>
      {/if}
    </button>
    {#if scope}
      <button class="scope-btn" tabindex="-1" aria-label="{database.activeDb === node.label ? 'In use' : 'Use for queries'} — {node.label}" aria-pressed={database.activeDb === node.label}
        onclick={() => database.setActiveDb(node.label)}>{database.activeDb === node.label ? 'In use' : 'Use for queries'}</button>
    {/if}
  </div>
{/snippet}
{#if newTableIn !== null}
  <LazyMount lazy={TableDesignerLazy} what="the table designer" quiet onerror={() => (newTableIn = null)} props={{ create: true, schema: newTableIn, onclose: () => (newTableIn = null) }} />
{/if}
<style>
  .scope-btn { flex: none; border: none; background: transparent; color: var(--accent-text); font-size: var(--fs-xs); padding-inline: var(--sp-2); block-size: 100%; }
  .scope-btn:hover { background: var(--hover); }
  .schema-tree {
    display: flex;
    flex-direction: column;
    gap: 0;
    min-width: 0;
  }
  .tree-loading, .tree-empty { display: flex; align-items: center; gap: 6px; padding: 8px 6px; font-size: var(--fs-s); color: var(--text-dim); }
  .tree-empty-wrap { flex-wrap: wrap; row-gap: var(--sp-1); }
  .link-btn { border: 0; padding: 0; background: none; color: var(--accent-text); font: inherit; font-weight: 500; cursor: pointer; text-align: start; }
  .link-btn:hover { text-decoration: underline; }
  .link-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; border-radius: var(--radius-s); }
  .node {
    display: flex;
    align-items: center;
    gap: 4px;
    height: 25px;
    padding-inline-end: 4px;
    border-radius: var(--radius-s);
    min-width: 0;
  }
  .node:hover {
    background: var(--hover);
  }
  /* The one row look (app.css .side-row): selected = tint + bold name, focus = inset ring. */
  .node.selected { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .node.selected .nl-text { font-weight: 600; }
  .node:focus-visible {
    outline-offset: -2px;
  }
  /* Active database = bold, like Workbench's default schema. */
  .node.active-db .nl-text {
    font-weight: 600;
    color: var(--text);
  }
  .node.active-db .node-icon {
    color: var(--accent-text);
  }
  .redis-type-chip {
    flex-shrink: 0;
    padding: 0 var(--sp-1);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    line-height: 1.4;
    text-transform: uppercase;
  }
  .redis-type-chip.is-info {
    background: var(--info-soft);
    color: var(--info);
  }
  .redis-type-chip.is-accent {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .redis-type-chip.is-ok {
    background: var(--success-soft);
    color: var(--success);
  }
  .redis-type-chip.is-warn {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .caret {
    display: grid;
    place-items: center;
    width: 15px;
    height: 15px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    flex-shrink: 0;
  }
  .caret-spacer {
    width: 15px;
    flex-shrink: 0;
  }
  .node-icon {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .node-icon.table,
  .node-icon.view,
  .node-icon.collection {
    color: var(--accent-text);
  }
  /* Routines get a muted-accent tone so they read as distinct from data objects. */
  .node-icon.procedure,
  .node-icon.function {
    color: color-mix(in srgb, var(--accent) 45%, var(--text));
  }
  .node-icon.database,
  .node-icon.schema {
    color: color-mix(in srgb, var(--accent) 80%, var(--text));
  }
  .node-label {
    display: flex;
    align-items: center; /* not baseline: on a 36 px touch row that sits above the caret and icon */
    gap: 6px;
    min-width: 0;
    flex: 1;
    border: none;
    background: transparent;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    height: 100%;
    padding: 0;
  }
  .nl-text {
    font-size: var(--fs-s);
    min-width: 0;
    /* Name is the primary value: it only shrinks as a last resort. */
    flex: 0 1 auto;
  }
  .nl-detail {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    min-width: 0;
    /* Types and row-count estimates line up at the trailing edge. */
    margin-inline-start: auto;
    padding-inline-end: 4px;
    font-variant-numeric: tabular-nums;
    /* Engine/detail is secondary: shrinks (and ellipsises away) ~100× faster
       than the name, so a long engine never crowds out the table name. */
    flex: 0 100 auto;
  }
  /* Windowed mode: every row is exactly one .node tall (see ROW_H). */
  .fixed-h {
    display: flex;
    align-items: center;
    height: 25px;
    padding-top: 0;
    padding-bottom: 0;
    box-sizing: border-box;
  }
  .tree-rows {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .tree-pad {
    flex-shrink: 0;
  }
  .node-empty {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-style: italic;
    padding-top: 2px;
    padding-bottom: 2px;
  }
  /* Truncation tail when a node's children exceed the render cap. */
  .node-more {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-style: italic;
    padding-top: 2px;
    padding-bottom: 2px;
  }
  /* Inline failed-expand row (replaces the toast-only failure). */
  .node-failed {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--danger);
    padding-top: 2px;
    padding-bottom: 2px;
  }
  .node-failed-retry { border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); font-size: var(--fs-xs); padding: 0 6px; cursor: pointer; }
  .node-failed-retry:hover { border-color: var(--accent-line); color: var(--accent-text); }
  .ellipsis { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .back-btn { display: inline-flex; align-items: center; gap: 2px; padding: 1px 4px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: .06em; cursor: pointer; }
  .back-btn:hover { border-color: var(--accent); }
  .hit-head { display: flex; align-items: center; gap: 6px; padding: 4px 8px; font-size: var(--fs-s); font-weight: 600; color: var(--text-dim); }
  .hit-scan { text-transform: none; letter-spacing: 0; }
  .hit { display: flex; align-items: center; gap: 6px; width: 100%; padding: 4px 8px; background: none; border: none; color: var(--text); font-size: var(--fs-s); text-align: start; cursor: pointer; }
  .hit.selected { background: var(--sel-fill); box-shadow: var(--sel-edge); color: var(--text); }
  .hit:hover { background: var(--accent-soft); }
  .hit-name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hit-schema { flex: 0 0 auto; max-width: 45%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text-dim); font-size: var(--fs-xs); }
  .tree-search { flex-shrink: 0; padding: 8px; }
  .tree-search-clear { inline-size: 24px; block-size: 24px; display: grid; place-items: center; border: none; background: transparent; color: var(--text-dim); cursor: pointer; padding: 0; flex-shrink: 0; }
  .tree-search-clear.on { color: var(--accent-text); }
  .tree-search-clear:hover { color: var(--text); }
  @media (max-width: 640px) {
    .node { height: 36px; }
    .nl-text { font-size: var(--fs-l); }
    .nl-detail { font-size: var(--fs-s); }
    .tree-loading, .tree-empty { font-size: var(--fs-m); }
  }
</style>
