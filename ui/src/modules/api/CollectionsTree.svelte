<script module lang="ts">
  import { getCollator } from '../../lib/intlCache';
  const COL_TREE_COLLATOR = getCollator();
</script>

<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { safeJsonParse } from '../../lib/safeJson';
  import { tick, type Snippet } from 'svelte';
  import { rowMenu } from '../../lib/rowMenu';
  // Saved requests, grouped into collections and nested folders (parent_id).
  // Click a request to open it (an already-open or edited tab is never
  // overwritten — see apiClient.placeDraft). Row actions live in one ⋯ /
  // right-click menu per row instead of four always-visible icons.
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  import { downloadBlobUrl } from '../../lib/downloadBlob';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import MethodTag, { methodWord } from './MethodTag.svelte';
  import { repoLinks } from './repo/repoLinks.svelte';
  import { apiPageState as filters } from './apiPageState.svelte';
  import { requestAddress } from '../../lib/stores/apiClient/tabLabels'; import { BROKER_LABEL, BROKERS, isMessageMethod } from '../../lib/api/messageShape';
  import { apiClient, HTTP_METHODS } from '../../lib/stores/apiClient.svelte'; import { savedAccess } from '../../lib/stores/apiClient/savedAccess.svelte';
  /** The API client's home workspace: stable across workspace switches. */
  const homeWs = $derived(apiClient.wsId());
  import { authedBlobUrl } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import type { ApiCollection, ApiRequestItem as ApiRequest, BrokerKind } from '../../lib/api/types';
  import {
    buildMoveToMenuItems,
    copySavedRequestCurl,
    duplicateSavedRequest,
    moveSavedRequest,
    renameSavedRequest,
  } from './requestActions';

  interface Props {
    /** The pane's views (Requests | Automations | History), its header; without them (a phone) the header names the page. */
    views?: Snippet;
    /** The collection the page shows beside its code: marked here in place of the open request. */
    besideCode?: string | null;
    /** A request was opened / created (the page shows the editor). */
    onopen?: () => void;
  }
  let { views, besideCode = null, onopen }: Props = $props();
  const treeId = $props.id();

  interface TreeNode {
    col: ApiCollection;
    items: ApiRequest[];
    children: TreeNode[];
    /** Requests in this node + all descendants (as shown — filtered while searching). */
    count: number;
  }
  /** One flattened, fixed-height row of the windowed tree. */
  type Row =
    | { kind: 'col'; id: string; node: TreeNode; depth: number; open: boolean }
    | { kind: 'req'; id: string; r: ApiRequest; depth: number }
    | { kind: 'empty'; id: string; col: ApiCollection; depth: number }
    | { kind: 'section'; id: string };
  // One line per row; keep the windowed list's estimate in sync (row + 1 px gap).
  const ROW_H = $derived(viewport.isMobile ? 45 : 29);
  /** ⌘F text of a tree row — what it shows, in DOM order. */
  function rowFindText(row: Row): string {
    if (row.kind === 'col') return `${row.node.col.name}\n${row.node.count}`;
    if (row.kind === 'req') return `${methodWord(row.r.method)}\n${row.r.name}`;
    if (row.kind === 'empty') return 'Empty — add a request';
    return 'Ungrouped';
  }

  let collapsed: Record<string, boolean> = $state({});
  let collapsedWs: string | null = null;
  function collapsedStorageKey(wid: string | null): string {
    return `otto_api_col_collapsed:${wid ?? ''}`;
  }
  function saveCollapsed(): void {
    const wid = homeWs;
    if (!wid) return;
    try { localStorage.setItem(collapsedStorageKey(wid), JSON.stringify(collapsed)); }
    catch { /* quota / private browsing */ }
  }
  // Load persisted folder collapse state (U43; one slot per home workspace).
  $effect(() => {
    const wid = homeWs;
    if (wid === collapsedWs) return;
    collapsedWs = wid;
    if (!wid) { collapsed = {}; return; }
    try {
      const raw = localStorage.getItem(collapsedStorageKey(wid));
      const parsed = safeJsonParse<unknown>(raw, null);
      collapsed = parsed && typeof parsed === 'object' ? (parsed as Record<string, boolean>) : {};
    } catch {
      collapsed = {};
    }
  });
  const canEdit = $derived(apiClient.home.canEdit);
  const origins = $derived(apiClient.home.origins(apiClient.collections, (c) => c.parent_id ?? ''));
  // Rows compare against this derived, NOT `apiClient.draft.requestId`: the
  // draft is replaced on every keystroke in the builder, and a derived only
  // notifies when its value changes — so typing no longer re-runs every row.
  const activeRequestId = $derived(besideCode ? null : (apiClient.draft.requestId ?? null));

  // The saved filters survive a trip through History or Automations.
  const methodFilter = $derived(filters.collectionMethod);
  let query = $state(filters.collectionSearch);
  let _searchTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    const v = filters.collectionSearch;
    clearTimeout(_searchTimer);
    // Clearing is instant; typing settles for 120 ms.
    if (!v.trim()) query = '';
    else _searchTimer = setTimeout(() => { query = v; }, 120);
    return () => clearTimeout(_searchTimer);
  });
  const tokens = $derived(query.trim().toLowerCase().split(/\s+/).filter(Boolean));
  const isFiltering = $derived(tokens.length > 0 || methodFilter !== 'ALL');
  // Match across the entire collection path, even when different words
  // match different ancestors. Build these strings once per list refresh.
  const hay = $derived.by(() => {
    const paths = new Map<string, string>();
    function walk(nodes: TreeNode[], path = '') {
      for (const { col, children } of nodes) {
        const here = path + ' ' + col.name;
        paths.set(col.id, here);
        walk(children, here);
      }
    }
    walk(fullTree);
    return apiClient.requests.map(r =>
      [r.method, r.name, r.url, paths.get(r.collection_id ?? '')].join(' ').toLowerCase());
  });
  // The matching request ids, computed ONCE per query in one plain loop — the
  // tree filter below then only does Set lookups (it used to read two derived
  // signals per request per filter pass: ~25 ms of a 50 ms frame at 3k).
  const matched = $derived.by(() => {
    if (tokens.length === 0 && methodFilter === 'ALL') return null;
    const toks = tokens;
    const mFilter = methodFilter;
    const h = hay;
    const reqs = apiClient.requests;
    const out = new Set<string>();
    for (let i = 0; i < reqs.length; i++) {
      if (mFilter !== 'ALL' && reqs[i].method.toUpperCase() !== mFilter) continue;
      if (toks.length > 0) {
        const s = h[i];
        let ok = true;
        for (const t of toks) if (!s.includes(t)) { ok = false; break; }
        if (!ok) continue;
      }
      out.add(reqs[i].id);
    }
    return out;
  });

  // Index once per list change: O(R log R + C log C), instead of re-filtering
  // every request and collection for every collection (O(C·(R+C))).
  const byOrder = <T extends { position: number; name: string }>(a: T, b: T): number =>
    a.position - b.position || COL_TREE_COLLATOR.compare(a.name, b.name);
  const childCols = $derived.by(() => {
    const m = new Map<string | null, ApiCollection[]>();
    for (const c of apiClient.collections) {
      const k = c.parent_id ?? null;
      const list = m.get(k);
      if (list) list.push(c);
      else m.set(k, [c]);
    }
    for (const list of m.values()) list.sort(byOrder);
    return m;
  });
  const reqsByCol = $derived.by(() => {
    const m = new Map<string, ApiRequest[]>();
    for (const r of apiClient.requests) {
      if (!r.collection_id) continue;
      const list = m.get(r.collection_id);
      if (list) list.push(r);
      else m.set(r.collection_id, [r]);
    }
    for (const list of m.values()) list.sort(byOrder);
    return m;
  });

  function buildTree(parentId: string | null, seen: Set<string>): TreeNode[] {
    return (childCols.get(parentId) ?? []).flatMap((col) => {
      if (seen.has(col.id)) return []; // a parent_id cycle must not recurse forever
      seen.add(col.id);
      const items = reqsByCol.get(col.id) ?? [];
      const children = buildTree(col.id, seen);
      return [{ col, items, children, count: items.length + children.reduce((n, c) => n + c.count, 0) }];
    });
  }
  // Prune the tree to matching branches: keep a node when its own name matches
  // (all items kept, unless a method filter is active), when any of its
  // requests match (only those kept), or when a descendant survives — so
  // ancestor folders stay visible as context.
  function filterTree(nodes: TreeNode[], hit: Set<string>): TreeNode[] {
    return nodes.flatMap((node) => {
      if (tokens.length > 0 && methodFilter === 'ALL' && tokens.every(t => node.col.name.toLowerCase().includes(t))) return [node];
      const items = node.items.filter((r) => hit.has(r.id));
      const children = filterTree(node.children, hit);
      if (items.length === 0 && children.length === 0) return [];
      return [{ col: node.col, items, children, count: items.length + children.reduce((n, c) => n + c.count, 0) }];
    });
  }
  const fullTree = $derived(buildTree(null, new Set()));
  const tree = $derived(matched ? filterTree(fullTree, matched) : fullTree);
  const ungrouped = $derived(
    apiClient.requests
      .filter((r) => !r.collection_id && (matched === null || matched.has(r.id)))
      .sort((a, b) => COL_TREE_COLLATOR.compare(a.name, b.name)),
  );
  const isEmpty = $derived(apiClient.collections.length === 0 && apiClient.requests.length === 0);
  // Big workspaces open with folders collapsed (an explicit toggle wins).
  const defaultCollapsed = $derived(apiClient.requests.length > 500);
  function isCollapsed(id: string): boolean {
    return collapsed[id] ?? defaultCollapsed;
  }

  // Flatten the visible tree for the windowed list (only ~viewport rows mount).
  let folded = $state.raw<Record<string, boolean>>({});
  $effect(() => { void query; void methodFilter; folded = {}; });
  const rows = $derived.by(() => {
    const out: Row[] = [];
    const filtering = isFiltering;
    const walk = (nodes: TreeNode[], depth: number): void => {
      for (const node of nodes) {
        // Search expands matches without changing the underlying tree.
        const open = filtering ? !folded[node.col.id] : !isCollapsed(node.col.id);
        out.push({ kind: 'col', id: `c:${node.col.id}`, node, depth, open });
        if (!open) continue;
        walk(node.children, depth + 1);
        for (const r of node.items) out.push({ kind: 'req', id: `r:${r.id}`, r, depth: depth + 1 });
        if (node.items.length === 0 && node.children.length === 0 && !filtering) {
          out.push({ kind: 'empty', id: `e:${node.col.id}`, col: node.col, depth: depth + 1 });
        }
      }
    };
    walk(tree, 0);
    if (ungrouped.length > 0) {
      out.push({ kind: 'section', id: 'ungrouped' });
      for (const r of ungrouped) out.push({ kind: 'req', id: `r:${r.id}`, r, depth: 0 });
    }
    return out;
  });
  const reqCount = $derived(tree.reduce((n, node) => n + node.count, ungrouped.length));
  // Keep the marked row mounted (and its highlight) while scrolled away.
  const activeRow = $derived(besideCode ? `c:${besideCode}` : activeRequestId ? `r:${activeRequestId}` : null);
  const activeIndex = $derived(activeRow ? rows.findIndex((row) => row.id === activeRow) : -1);

  let treeEl = $state<HTMLDivElement>();
  let jumpIndex = $state(-1);
  let jumpVersion = $state(0);
  // The collection whose page was opened comes into view once. Forgotten right
  // after, so that folding another one later does not scroll back to it.
  let revealed: string | null = null;
  $effect(() => {
    const at = activeIndex;
    if (!besideCode) { revealed = null; return; }
    if (at < 0 || revealed === besideCode) return;
    revealed = besideCode;
    jumpIndex = at;
    void tick().then(() => { if (jumpIndex === at) jumpIndex = -1; });
  });
  let searchEl: HTMLInputElement;
  /** A message's saved method is its broker: "SQS messages". */
  const methodName = (m: string): string => (isMessageMethod(m) ? `${BROKER_LABEL[m.toLowerCase() as BrokerKind]} messages` : m);
  function openMethodFilter(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, ['ALL', ...HTTP_METHODS, ...BROKERS.map((b) => b.toUpperCase())].map((m) => ({
      label: m === 'ALL' ? 'All methods' : methodName(m),
      checked: methodFilter === m,
      action: () => { filters.collectionMethod = m; },
    })), { align: 'end' });
  }
  function resetFilters(): void {
    filters.collectionMethod = 'ALL';
    filters.collectionSearch = query = '';
    searchEl?.focus();
  }

  async function onSearchKey(e: KeyboardEvent) {
    if (e.isComposing || e.repeat || e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === 'Escape') {
      if (filters.collectionSearch || methodFilter !== 'ALL') {
        e.preventDefault();
        e.stopPropagation();
        resetFilters();
      }
      return;
    }
    if (e.key !== 'Enter' && e.key !== 'ArrowDown') return;
    e.preventDefault();
    // Flush the debounce before reading results, including paste + Enter.
    query = filters.collectionSearch;
    const index = rows.findIndex(r => r.kind === 'req');
    const first = rows[index];
    if (first?.kind !== 'req') return;
    jumpIndex = index;
    jumpVersion++;
    if (e.key === 'Enter' && !isImeComposing(e)) return openRequest(first.r);
    await tick();
    treeEl?.querySelector<HTMLButtonElement>('.req-open')?.focus({ preventScroll: true });
  }

  function toggle(id: string): void {
    if (isFiltering) {
      folded = { ...folded, [id]: !folded[id] };
      return;
    }
    collapsed[id] = !isCollapsed(id);
    saveCollapsed();
  }
  function setAllCollapsed(state: boolean): void {
    const next: Record<string, boolean> = {};
    for (const c of apiClient.collections) next[c.id] = state;
    if (isFiltering) { folded = next; return; }
    collapsed = next;
    saveCollapsed();
  }
  function paneMenu(): MenuItem[] {
    if (apiClient.home.needsWorkspace && isEmpty) {
      return [{ label: 'Refresh collections', icon: 'refresh', action: () => void apiClient.loadAll() }];
    }
    const items: MenuItem[] = [];
    if (canEdit) items.push({ label: 'New collection…', icon: 'folder', action: () => void newCollection(null) });
    if (canEdit) items.push({ label: 'Add a repository…', icon: 'branch', action: () => repoLinks.open() });
    if (apiClient.collections.length > 0) {
      if (items.length > 0) items.push({ separator: true });
      items.push(
        { label: 'Expand all folders', icon: 'chevronDown', action: () => setAllCollapsed(false) },
        { label: 'Collapse all folders', icon: 'chevronRight', action: () => setAllCollapsed(true) },
      );
    }
    if (items.length > 0) items.push({ separator: true });
    items.push({ label: 'Refresh collections', icon: 'refresh', action: () => void apiClient.loadAll({ force: true }) });
    return items;
  }

  let destroyed = false;
  let prompting = false;
  const deletingIds = new Set<string>();
  $effect(() => () => { destroyed = true; });

  async function newCollection(parentId: string | null): Promise<void> {
    if (!canEdit || (typeof prompting === 'boolean' && prompting) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    prompting = true;
    try {
      const name = await confirmer.promptText(parentId ? 'Folder name' : 'Collection name', {
        title: parentId ? 'New folder' : 'New collection',
        confirmLabel: 'Create',
      });
      if (!name || (typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      const saved = await apiClient.saveCollection({ name, parent_id: parentId }, undefined);
      if (saved && parentId && !(typeof destroyed === 'boolean' && destroyed) && apiClient.wsId?.() === targetWs) collapsed[parentId] = false;
    } finally {
      prompting = false;
    }
  }

  async function renameCollection(col: ApiCollection): Promise<void> {
    if ((typeof prompting === 'boolean' && prompting) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    prompting = true;
    try {
      const name = await confirmer.promptText('Name', {
        title: col.parent_id ? 'Rename folder' : 'Rename collection',
        confirmLabel: 'Rename',
        initial: col.name,
      });
      if (!name || name === col.name || (typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      await apiClient.saveCollection({ name, parent_id: col.parent_id }, col.id);
    } finally {
      prompting = false;
    }
  }

  async function deleteCollection(col: ApiCollection): Promise<void> {
    const key = `col:${col.id}`;
    if ((typeof deletingIds !== 'undefined' && deletingIds.has(key)) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    const kind = col.parent_id ? 'folder' : 'collection';
    if (typeof deletingIds !== 'undefined') deletingIds.add(key);
    try {
      if (!(await confirmer.ask(
        `Delete ${kind} “${col.name}”? Folders inside it are deleted too. Its requests are kept and move to “Ungrouped”.`,
        { title: `Delete ${kind}` },
      ))) return;
      if ((typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      await apiClient.deleteCollection(col.id);
    } finally {
      if (typeof deletingIds !== 'undefined') deletingIds.delete(key);
    }
  }

  async function deleteRequest(r: ApiRequest): Promise<void> {
    const key = `req:${r.id}`;
    if ((typeof deletingIds !== 'undefined' && deletingIds.has(key)) || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetWs = apiClient.wsId?.();
    if (typeof deletingIds !== 'undefined') deletingIds.add(key);
    try {
      if (!(await confirmer.ask(`Delete the saved request “${r.name}”? Its stored credentials are removed from the Keychain. History entries stay.`, { title: 'Delete request' }))) return;
      if ((typeof destroyed === 'boolean' && destroyed) || apiClient.wsId?.() !== targetWs) return;
      await apiClient.deleteRequest(r.id);
    } finally {
      if (typeof deletingIds !== 'undefined') deletingIds.delete(key);
    }
  }

  // The tree holds summaries; the full row is fetched on open (perf2 N1).
  // Generation fence guarantees a slow fetch for click A never overrides a newer click B (UX #79).
  let openGen = 0;
  async function openRequest(r: ApiRequest): Promise<void> {
    const gen = ++openGen;
    if ((await apiClient.openRequest(r.id)) && gen === openGen) onopen?.();
  }

  function newRequestIn(col: ApiCollection): void {
    collapsed[col.id] = false;
    apiClient.newDraft(col.id);
    onopen?.();
  }

  // Export the collection to OpenAPI directly as a Blob without parsing and
  // re-stringifying the entire specification in the webview.
  let exportingColId = $state<string | null>(null);
  async function exportOpenApi(col: ApiCollection): Promise<void> {
    const wsId = homeWs;
    if (!wsId || exportingColId === col.id) return;
    exportingColId = col.id;
    try {
      const url = await authedBlobUrl(`/workspaces/${wsId}/api-client/collections/${encodeURIComponent(col.id)}/openapi`);
      const name = `${col.name.replace(/[^\w.-]+/g, '_') || 'collection'}.openapi.json`;
      if (await downloadBlobUrl(url, name)) toasts.success('Exported as OpenAPI', name);
    } catch (e) {
      toastError('Couldn’t export the collection', e);
    } finally {
      exportingColId = null;
    }
  }

  /** How many requests a collection holds, its folders included. */
  function requestsIn(id: string): number {
    const inside = apiClient.sync.removedFolders(id);
    return apiClient.requests.filter((r) => r.collection_id && inside.has(r.collection_id)).length;
  }

  function collectionMenu(e: MouseEvent | KeyboardEvent, col: ApiCollection): void {
    const items: MenuItem[] = [
      ...repoLinks.menu(col.id, canEdit),
      { label: 'New request here', icon: 'plus', action: () => newRequestIn(col) },
      ...(canEdit ? [
        { label: 'New folder…', icon: 'folder', action: () => void newCollection(col.id) },
        { label: 'Use a preset…', icon: 'layers', disabled: !requestsIn(col.id), title: requestsIn(col.id) ? undefined : 'It has no requests yet', action: () => { savedAccess.target = { id: col.id, name: col.name, requests: requestsIn(col.id) }; } },
      ] : []),
      { label: 'Export as OpenAPI', icon: 'download', action: () => void exportOpenApi(col) },
      ...(canEdit
        ? [
            { separator: true },
            { label: 'Rename…', icon: 'edit', action: () => void renameCollection(col) },
            { label: 'Delete…', icon: 'trash', danger: true, action: () => void deleteCollection(col) },
          ]
        : []),
    ];
    ctxMenu.show(e, items);
  }

  function requestMenu(e: MouseEvent | KeyboardEvent, r: ApiRequest): void {
    const items: MenuItem[] = [
      { label: 'Open', icon: 'external', action: () => void openRequest(r) },
      ...(canEdit
        ? [
            { label: 'Rename…', icon: 'edit', action: () => void renameSavedRequest(r) },
            { label: 'Duplicate', icon: 'copy', action: () => void duplicateSavedRequest(r, onopen) },
            {
              label: 'Move to…',
              icon: 'folder',
              children: buildMoveToMenuItems(r.collection_id ?? null, (colId) => {
                void moveSavedRequest(r.id, colId);
                if (colId) collapsed[colId] = false;
              }),
            },
          ]
        : []),
      ...(isMessageMethod(r.method) ? [] : [{ label: 'Copy as cURL', icon: 'terminal' as const, action: () => void copySavedRequestCurl(r) }]),
      ...(canEdit
        ? [{ separator: true }, { label: 'Delete…', icon: 'trash', danger: true, action: () => void deleteRequest(r) }]
        : []),
    ];
    ctxMenu.show(e, items);
  }

  // ── Drag-and-drop requests into collections / Ungrouped ───────────────────
  const DRAG_MIME = 'application/x-otto-api-req';
  let draggedReqId = $state<string | null>(null);
  let draggedFromCol = $state<string | null>(null);
  let dropTarget = $state<string | null>(null);

  function onReqDragStart(e: DragEvent, r: ApiRequest): void {
    if (!canEdit) return;
    draggedReqId = r.id;
    draggedFromCol = r.collection_id ?? null;
    e.dataTransfer?.setData(DRAG_MIME, r.id);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
  }
  function onReqDragEnd(): void {
    draggedReqId = null;
    draggedFromCol = null;
    dropTarget = null;
  }
  function canDropOn(targetColId: string | null): boolean {
    return canEdit && !!draggedReqId && draggedFromCol !== targetColId;
  }
  function onDropZoneOver(e: DragEvent, targetColId: string | null): void {
    if (!canDropOn(targetColId)) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    dropTarget = targetColId ?? '__ungrouped__';
  }
  function onDropZoneLeave(e: DragEvent, key: string): void {
    const cur = e.currentTarget as HTMLElement | null;
    const related = e.relatedTarget as Node | null;
    if (cur && related && cur.contains(related)) return;
    if (dropTarget === key) dropTarget = null;
  }
  function onDropZoneDrop(e: DragEvent, targetColId: string | null): void {
    if (!canEdit) return;
    const id = draggedReqId || e.dataTransfer?.getData(DRAG_MIME) || null;
    const fromCol = draggedFromCol;
    onReqDragEnd();
    if (!id || fromCol === targetColId) return;
    e.preventDefault();
    e.stopPropagation();
    void moveSavedRequest(id, targetColId);
    if (targetColId) collapsed[targetColId] = false;
  }
</script>

{#snippet searchField()}
  <div class="input-group">
    <Icon name="search" size={12} />
    <input dir="auto" placeholder="Find" title="Find a request or folder ({plural(apiClient.requests.length, 'request')})" bind:this={searchEl}
      bind:value={filters.collectionSearch} aria-label="Search collections and requests" onkeydown={onSearchKey} />
    {#if filters.collectionSearch}
      <button class="icon-btn clear" onclick={() => { filters.collectionSearch = ''; searchEl.focus(); }} aria-label="Clear search" title="Clear search"><Icon name="x" size={12} /></button>
    {/if}
  </div>
  <button type="button" class="icon-btn method-filter" class:filtered={methodFilter !== 'ALL'} aria-haspopup="menu"
    aria-label={methodFilter === 'ALL' ? 'Filter by method' : `Filter by method: ${methodName(methodFilter)}`} title="Filter by method" onclick={openMethodFilter}>
    <Icon name="filter" size={14} />
  </button>
{/snippet}

<!-- Only while a method filters the list: which one, how many are left, and a way out. -->
{#snippet methodState()}
  <div class="filters">
    <button type="button" class="pill-toggle small on" aria-label="Show all methods" title="Show all methods" onclick={() => (filters.collectionMethod = 'ALL')}>{methodName(methodFilter)} only<Icon name="x" size={12} /></button>
    <span class="count">{plural(reqCount, 'request')}</span>
  </div>
{/snippet}

<ListPane
  {views}
  name={views ? undefined : 'API'}
  menu={canEdit || apiClient.collections.length > 0 || apiClient.requests.length > 0 ? paneMenu : undefined}
  menuAt="search"
  searchRow={isEmpty ? undefined : searchField}
  filterRow={isEmpty || methodFilter === 'ALL' ? undefined : methodState}
  loading={isEmpty && apiClient.listsPending}
  error={isEmpty && !apiClient.home.needsWorkspace ? apiClient.requestsLoadError : null}
  issue={apiClient.requestsIssue}
  onretry={() => void apiClient.loadAll()}
>
  {#if isEmpty && apiClient.home.needsWorkspace}
    <EmptyState icon="folder" title="Add a workspace to save requests"
      body="Collections need a workspace where you can edit requests."
      actionLabel="Add workspace" actionIcon="plus" onaction={() => (ui.newWorkspaceOpen = true)} />
  {:else}
    {#if !isEmpty && !apiClient.home.needsWorkspace && apiClient.requestsLoadError}
      <LoadState
        what="requests"
        variant="compact"
        loading={apiClient.loading}
        error={apiClient.requestsLoadError}
        issue={apiClient.requestsIssue}
        empty={false}
        onretry={() => void apiClient.loadAll({ force: true })}
      />
    {/if}
    <div
      class="tree-wrap" bind:this={treeEl}
      class:root-drop={dropTarget === '__ungrouped__'}
      role={rows.length ? 'tree' : 'group'}
      tabindex="-1"
      aria-label="Collections"
      style:--request-row-height={`${ROW_H - 1}px`}
      ondragover={(e) => onDropZoneOver(e, null)}
      ondragleave={(e) => onDropZoneLeave(e, '__ungrouped__')}
      ondrop={(e) => onDropZoneDrop(e, null)}
    >
      {#if isEmpty}
        <EmptyState
          icon="folder"
          title="No saved requests yet"
          body="Choose Save in a request to add it here. Collections group requests by API or feature."
        >
          {#if canEdit}
            <button class="btn ghost small" onclick={() => newCollection(null)}><Icon name="folder" size={12} />New collection</button>
          {/if}
        </EmptyState>
      {:else if isFiltering && rows.length === 0}
        <div class="state no-match">
          No requests match{query.trim() ? ` “${query.trim()}”` : ''}{methodFilter !== 'ALL' ? ` (${methodName(methodFilter)})` : ''}.
          <button class="btn ghost small" onclick={resetFilters}>Clear filters</button>
        </div>
      {:else}
        <VirtualList items={rows} estimateHeight={ROW_H} class="tree" key={(r) => r.id} pinnedIndex={activeIndex} scrollIndex={jumpIndex} scrollVersion={jumpVersion} findText={rowFindText}>
          {#snippet row(item: Row)}
            {#if item.kind === 'col'}
              {@render collectionNode(item.node, item.depth, item.open)}
            {:else if item.kind === 'req'}
              {@render requestRow(item.r, item.depth)}
            {:else if item.kind === 'empty'}
              <div class="vrow" role="none" ondragover={(e) => onDropZoneOver(e, item.col.id)} ondragleave={(e) => onDropZoneLeave(e, item.col.id)} ondrop={(e) => onDropZoneDrop(e, item.col.id)}>
                <button class="side-row-main empty-folder" role="treeitem" aria-selected="false" aria-level={item.depth + 1} class:drop-target={dropTarget === item.col.id} data-side-row style:--side-depth={item.depth + 1} onclick={() => newRequestIn(item.col)}>
                  Empty — add a request
                </button>
              </div>
            {:else}
              <div class="vrow" role="none" ondragover={(e) => onDropZoneOver(e, null)} ondragleave={(e) => onDropZoneLeave(e, '__ungrouped__')} ondrop={(e) => onDropZoneDrop(e, null)}>
                <div class="side-section-head ungrouped" class:drop-target={dropTarget === '__ungrouped__'}><span class="ssh-title">Ungrouped</span></div>
              </div>
            {/if}
          {/snippet}
        </VirtualList>
      {/if}
    </div>
    <!-- Announce filter results across both the tree and its empty state. -->
    <span class="sr-only" role="status">{isFiltering ? plural(reqCount, 'matching request') : ''}</span>
  {/if}
</ListPane>

{#snippet collectionNode(node: TreeNode, depth: number, isOpen: boolean)}
  <div class="vrow" role="none" ondragover={(e) => onDropZoneOver(e, node.col.id)} ondragleave={(e) => onDropZoneLeave(e, node.col.id)} ondrop={(e) => onDropZoneDrop(e, node.col.id)}>
    <div class="side-row has-acts col-head" role="treeitem" tabindex="-1" aria-level={depth + 1} aria-selected={besideCode === node.col.id} class:selected={besideCode === node.col.id}
      aria-labelledby={`${treeId}-col-${node.col.id}`} aria-expanded={isOpen} class:drop-target={dropTarget === node.col.id} style:--side-depth={depth}>
      <button use:rowMenu class="side-row-main col-toggle" id={`${treeId}-col-${node.col.id}`} data-side-row data-side-toggle aria-expanded={isOpen} aria-current={besideCode === node.col.id ? 'true' : undefined} onclick={() => toggle(node.col.id)} oncontextmenu={(e) => collectionMenu(e, node.col)}>
        <Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} />
        <span class="side-row-title col-name" title={node.col.name}>{node.col.name}</span>
        {#if repoLinks.links.has(node.col.id)}<span class="from-repo" role="img" aria-label="Read from a repository" title="Read from a repository"><Icon name="branch" size={12} /></span>{/if}
        {#if origins.get(node.col.id)}<span class="origin ellipsis" title="From {origins.get(node.col.id)}">{origins.get(node.col.id)}</span>{/if}
        <span class="side-row-trailing count" title="{node.count} requests">{node.count}</span>
      </button>
      <button class="icon-btn side-row-more" tabindex="-1" title="Actions for {node.col.name}" aria-label="Actions for {node.col.name}" onclick={(e) => collectionMenu(e, node.col)}>
        <Icon name="more" size={14} />
      </button>
    </div>
  </div>
{/snippet}

{#snippet requestRow(r: ApiRequest, depth: number)}
  <div class="vrow" role="none">
    <div class="side-row has-acts req-row" role="treeitem" tabindex="-1" aria-level={depth + 1}
      aria-labelledby={`${treeId}-req-${r.id}`} aria-selected={activeRequestId === r.id}
      class:selected={activeRequestId === r.id} class:dragging={draggedReqId === r.id} style:--side-depth={Math.min(depth, 4)}>
      <button
        use:rowMenu
        class="side-row-main req-open"
        id={`${treeId}-req-${r.id}`}
        data-side-row
        aria-current={activeRequestId === r.id ? 'true' : undefined}
        draggable={canEdit}
        ondragstart={(e) => onReqDragStart(e, r)}
        ondragend={onReqDragEnd}
        onclick={() => openRequest(r)}
        oncontextmenu={(e) => requestMenu(e, r)}
        title="{r.method} {requestAddress(r.url)}"
      >
        <MethodTag method={r.method} fixed plain />
        <span class="side-row-title rname ellipsis" dir="auto">{r.name}</span>
      </button>
      <button class="icon-btn side-row-more" tabindex="-1" title="Actions for {r.name}" aria-label="Actions for {r.name}" onclick={(e) => requestMenu(e, r)}>
        <Icon name="more" size={14} />
      </button>
    </div>
  </div>
{/snippet}

<style>
  .tree-wrap {
    display: flex;
    flex-direction: column;
    /* The list scrolls in here: over the pane's 8 px end padding, or a raised row is cut off above it. */
    block-size: calc(100% + 8px);
    margin-block-end: -8px;
    min-height: 0;
  }
  .clear {
    inline-size: 20px;
    block-size: 20px;
  }
  @media (pointer: coarse) {
    .clear {
      inline-size: var(--hit-min);
      block-size: var(--hit-min);
    }
  }
  .state {
    font-size: var(--fs-s);
    padding: 8px;
  }
  .no-match {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
    color: var(--text-dim);
  }
  /* Windowed list: every row is a fixed slot (the row + 1 px gap), the row's
     height set here so it always matches the list's estimate. */
  .tree-wrap :global(.tree) {
    flex: 1;
    min-height: 0;
  }
  .vrow {
    height: calc(var(--request-row-height) + 1px);
    padding-block-end: 1px;
    box-sizing: border-box;
  }
  .vrow .side-row-main {
    block-size: var(--request-row-height);
    min-block-size: 0;
  }
  .ungrouped {
    align-items: flex-end;
    block-size: 100%;
    padding-block-end: 4px;
    box-sizing: border-box;
  }
  .col-name {
    color: var(--text);
    font-weight: 600;
  }
  .from-repo {
    display: inline-flex;
    flex: none;
    color: var(--text-dim);
  }
  .count {
    margin-inline-start: auto;
    font-variant-numeric: tabular-nums;
  }
  .empty-folder {
    inline-size: 100%;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .empty-folder:hover {
    color: var(--accent-text);
    background: var(--hover);
  }
  .req-row.dragging {
    opacity: 0.5;
  }
  .drop-target {
    background: var(--accent-soft);
    outline: 1px solid var(--accent-line);
    outline-offset: -1px;
    border-radius: var(--radius-s);
  }
  .tree-wrap.root-drop {
    outline: 1px dashed var(--accent-line);
    outline-offset: -2px;
    border-radius: var(--radius-s);
  }
  .filters { display: flex; align-items: center; gap: var(--sp-2); color: var(--text-dim); font-size: var(--fs-s); }
  .method-filter.filtered { background: var(--accent-soft); color: var(--accent-text); }
  @media (max-width: 640px), (pointer: coarse) {
    .method-filter, .clear { min-block-size: 44px; }
    .method-filter { min-inline-size: 44px; }
    .vrow .side-row-more { min-inline-size: 44px; min-block-size: 44px; }
  }
  /* Origin workspace — only on rows whose names collide (originLabels). */
  .origin {
    flex: none;
    max-inline-size: 40%;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
