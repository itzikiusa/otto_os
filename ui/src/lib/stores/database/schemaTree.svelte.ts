import { getCollator } from '../../intlCache.ts';
import { safeJsonParse } from '../../safeJson';
// Database Explorer store — schema tree: the root load, lazy children,
// expansion, per-node prefix filters, row-count toggle, the server-side object
// search and the builder catalog (full database / table enumeration for the
// visual JOIN canvas). The DatabaseStore façade owns one instance as `tree`
// and delegates its public methods here; the tree's reactive state stays on the
// façade, because a connection switch snapshots and restores it with the rest.

import { api, isAbortError } from '../../api/client';
import type { DbSchemaGraph, Id, ObjectSearchResult, SchemaNode } from '../../api/types';
import { loadErrorText } from '../../loadError';
import { toastError } from '../../toastError';
import { saveFlag } from '../dbPrefs.svelte';
import type { DatabaseStore } from '../database.svelte';

const SCHEMA_COLLATOR = getCollator();

/** The DatabaseStore members this part reads and calls (its whole contract with the façade). */
export type SchemaTreeHost = Pick<
  DatabaseStore,
  | 'activeDb'
  | 'builderTablesCache'
  | 'childrenCache'
  | 'conn'
  | 'connBase'
  | 'connStatus'
  | 'epochs'
  | 'expanded'
  | 'loadingNodes'
  | 'nodeFilters'
  | 'objectSearchHits'
  | 'objectSearchQuery'
  | 'objectSearchScanned'
  | 'objectSearchScope'
  | 'objectSearchTruncated'
  | 'objectSearching'
  | 'objects'
  | 'refreshCompletions'
  | 'schemaLoading'
  | 'schemaRoot'
  | 'selectedConn'
  | 'selectedConnId'
  | 'showCounts'
>;

export class DbSchemaTreeStore {
  private readonly db: SchemaTreeHost;
  constructor(db: SchemaTreeHost) {
    this.db = db;
  }

  /** The schema read already carries the server version. Keep it with this
   *  response until its connection epoch is checked, including on warm-up. */
  async readSchemaRoot(id: Id, backgroundSignal?: AbortSignal) {
    let serverVersion: string | undefined;
    const lane = backgroundSignal ? api.bg : api;
    const root = await lane.get<SchemaNode[]>(`${this.db.connBase(id)}/schema`, backgroundSignal, {
      onHeaders: (headers) => { serverVersion = headers.get('X-Otto-Server-Version')?.trim(); },
    });
    return serverVersion ? { root, serverVersion } : { root };
  }

  private rootRequests = new Map<Id, symbol>();
  /** Root loads a person waited for, per connection. */
  private rootLoads = new Map<Id, number>();

  /** Load the root; true when it loaded. */
  async loadSchemaRoot(id: Id): Promise<boolean> {
    const epoch = this.db.epochs.of(id);
    const request = Symbol();
    this.rootRequests.set(id, request);
    this.rootLoads.set(id, (this.rootLoads.get(id) ?? 0) + 1);
    const current = () => this.rootRequests.get(id) === request && this.db.epochs.live(id, epoch);
    if (this.db.selectedConnId === id) this.db.schemaLoading = true;
    // Preserve any prior serverVersion/latency across a refresh's connecting dip.
    this.db.conn.mergeConnStatus(id, { phase: 'connecting', error: undefined });
    const started =
      typeof performance !== 'undefined' ? performance.now() : Date.now();
    try {
      const { root, ...version } = await this.readSchemaRoot(id);
      // Closed mid-fetch: write NOTHING (a status merge would resurrect the
      // connStatus entry closeConnection just deleted).
      if (!current()) return false;
      // The singleton tree belongs to the SELECTED connection only — a
      // background load (tab switched away mid-fetch) must not clobber it; its
      // snapshot re-fetches on restore (see restoreSnapshot's empty-root path).
      if (this.db.selectedConnId === id) {
        this.db.schemaRoot = root;
        // Redis: default the active keyspace to the first DB (db0) so commands have
        // a clear, visible target and the tree marks it. Won't override a restored
        // selection. (`kind === 'keyspace'` only matches Redis.)
        if (!this.db.activeDb) {
          const ks = root.find((n) => n.kind === 'keyspace');
          if (ks) this.db.activeDb = ks.id;
        }
      }
      // Preserve a previously reported version if this server omits the header.
      const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
      this.db.conn.touchActivity?.(id);
      this.db.conn.mergeConnStatus(id, {
        phase: 'ready',
        error: undefined,
        ...version,
        latencyMs: Math.round(now - started),
      });
      return true;
    } catch (e) {
      if (!current()) return false; // closed or superseded: no status, no toast
      // A hard failure drops any stale health data (replace, not merge).
      // SchemaTree renders this phase inline ("Couldn’t connect" + Retry) — no
      // toast on top of it.
      this.db.conn.setConnStatus(id, { phase: 'error', error: loadErrorText(e) });
      return false;
    } finally {
      // The singleton loading flag tracks the selected connection's tree.
      if (current() && this.db.selectedConnId === id) this.db.schemaLoading = false;
      if (this.rootRequests.get(id) === request) this.rootRequests.delete(id);
    }
  }

  /** Re-fetch the schema root, clearing the children + completion + object
   *  caches, then re-open the branches that were open (so a Refresh or a DDL
   *  statement does not collapse the tree the user is working in). */
  async refreshSchema(): Promise<void> {
    const id = this.db.selectedConnId;
    if (!id) return;
    const epoch = this.db.epochs.of(id);
    const wasOpen = this.db.expanded;
    this.db.childrenCache = new Map();
    this.db.builderTablesCache = new Map();
    this.db.expanded = new Set();
    this.outdated.delete(id);
    this.db.objects?.invalidateCache?.(id);
    // Clear the daemon's smart-completion snapshot too so suggestions reflect
    // the schema the user just refreshed (fire-and-forget; non-blocking).
    void this.db.refreshCompletions(id);
    if (await this.loadSchemaRoot(id)) await this.reopen(id, epoch, null, wasOpen);
  }

  /** Open connections whose tree was read before a schema change elsewhere;
   *  each is read again when it is next on screen. */
  private outdated = new Set<Id>();

  /** Background reads of a tree, one per connection; `again`: the schema
   *  changed while it was on the wire. */
  private refreshes = new Map<Id, { again: boolean; done: Promise<boolean> }>();

  /** The schema of these connections changed (`db_schema`: a statement run in
   *  another window, by another person or by an agent). Without ids it may be
   *  any of them. */
  schemaChanged(ids?: readonly Id[]): Promise<boolean> {
    const selected = this.db.selectedConnId;
    const open = new Set(this.db.conn.snapshots.keys());
    if (selected) open.add(selected);
    for (const id of ids ?? open) if (open.has(id)) this.outdated.add(id);
    if (!selected || (ids && !ids.includes(selected))) return Promise.resolve(true);
    return this.refreshQuietly(true);
  }

  /** The connection on screen changed: catch its tree up if it is behind. */
  catchUpSelected(): void {
    const id = this.db.selectedConnId;
    if (id && this.outdated.has(id)) void this.refreshQuietly(true);
  }

  /** Read the tree on screen again in the background: the root and the open
   *  branches. Nothing is cleared, collapsed or marked loading, a branch the
   *  person touches meanwhile is theirs, and a failed read keeps the tree
   *  (`false`, so a poll backs off). `changed` says the schema did change: a
   *  read already on the wire may predate that, so one more follows it. */
  refreshQuietly(changed = false): Promise<boolean> {
    const id = this.db.selectedConnId;
    if (!id) return Promise.resolve(true);
    const running = this.refreshes.get(id);
    if (running) {
      if (changed) running.again = true;
      return running.done;
    }
    const run = { again: false, done: Promise.resolve(true) };
    this.refreshes.set(id, run);
    run.done = this.refreshUntilCurrent(id, run);
    return run.done;
  }

  private async refreshUntilCurrent(id: Id, run: { again: boolean }): Promise<boolean> {
    try {
      let ok: boolean;
      do {
        run.again = false;
        ok = await this.readAgain(id, run);
      } while (run.again);
      return ok;
    } finally {
      this.refreshes.delete(id);
    }
  }

  /** One read for `refreshQuietly`. For a tree not known to be outdated (the
   *  slow poll, for changes made outside Otto) what is derived from it is
   *  dropped only when the answer differs. */
  private async readAgain(id: Id, run: { again: boolean }): Promise<boolean> {
    // Not on screen, or still loading: an outdated one is read when it stands.
    if (this.db.selectedConnId !== id || this.db.connStatus.get(id)?.phase !== 'ready') return true;
    if (this.rootRequests.has(id) || this.db.schemaLoading) return true;
    const changed = this.outdated.has(id);
    const epoch = this.db.epochs.of(id);
    const loads = this.rootLoads.get(id);
    // A load the person asked for meanwhile is newer than this one.
    const stale = (): boolean =>
      !this.db.epochs.live(id, epoch) || this.db.selectedConnId !== id || this.rootLoads.get(id) !== loads;
    const bg = new AbortController().signal;
    // A Redis branch is a key scan, not a catalog read: only its databases.
    const branches = this.db.selectedConn?.kind !== 'redis';
    const seqs = new Map(this.childrenSeq);
    const touched = (nodeId: string): boolean =>
      this.childrenSeq.get(nodeId) !== seqs.get(nodeId) || this.db.loadingNodes.has(nodeId);
    const before = this.db.childrenCache;
    const fresh = new Map<string, SchemaNode[]>();
    let complete = true;
    let root: SchemaNode[];
    try {
      root = (await this.readSchemaRoot(id, bg)).root;
    } catch {
      return false;
    }
    let level = root;
    while (branches && level.length > 0 && !stale()) {
      const open = level.filter((n) => n.has_children && this.db.expanded.has(n.id) && before.has(n.id) && !touched(n.id));
      const below: SchemaNode[] = [];
      let cursor = 0;
      const worker = async (): Promise<void> => {
        while (cursor < open.length && !stale()) {
          const node = open[cursor++];
          let kids = before.get(node.id) ?? [];
          try {
            kids = await api.bg.post<SchemaNode[]>(`${this.db.connBase(id)}/schema/children`, {
              path: node.id,
              filter: this.db.nodeFilters.get(node.id) || undefined,
              counts: this.db.showCounts || undefined,
            }, bg);
          } catch {
            complete = false;
          }
          fresh.set(node.id, kids);
          for (const kid of kids) below.push(kid);
        }
      };
      await Promise.all(Array.from({ length: Math.min(4, open.length) }, worker));
      level = below;
    }
    if (stale()) return true;
    const same = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);
    // What a branch lists no longer, with everything that was open under it.
    const gone = new Set<string>();
    const drop = (was: SchemaNode[] | undefined, now: SchemaNode[]): void => {
      const left = new Set(now.map((n) => n.id));
      const queue = (was ?? []).filter((n) => !left.has(n.id)).map((n) => n.id);
      for (let nodeId = queue.pop(); nodeId !== undefined; nodeId = queue.pop()) {
        gone.add(nodeId);
        for (const kid of before.get(nodeId) ?? []) queue.push(kid.id);
      }
    };
    drop(this.db.schemaRoot, root);
    for (const [nodeId, kids] of fresh) drop(before.get(nodeId), kids);
    let differs = !same(root, this.db.schemaRoot);
    if (differs) this.db.schemaRoot = root;
    if (branches) {
      const next = new Map(this.db.childrenCache);
      for (const [nodeId, kids] of fresh) {
        if (touched(nodeId) || same(kids, next.get(nodeId))) continue;
        next.set(nodeId, kids);
        differs = true;
      }
      if (changed || differs) {
        // A closed branch was not read: it loads again when opened. It leaves
        // the open set with its rows, or it would come back open and empty.
        for (const nodeId of next.keys()) {
          if (!fresh.has(nodeId) && !touched(nodeId)) gone.add(nodeId);
        }
        for (const nodeId of gone) next.delete(nodeId);
        if ([...this.db.expanded].some((n) => gone.has(n))) {
          this.db.expanded = new Set([...this.db.expanded].filter((n) => !gone.has(n)));
        }
        this.db.childrenCache = next;
      }
    }
    if (complete && !run.again) this.outdated.delete(id);
    if (changed || differs) {
      this.db.builderTablesCache = new Map();
      this.db.objects?.invalidateCache?.(id);
      void this.db.refreshCompletions(id);
      await this.db.objects?.refreshObjectQuietly?.();
    }
    return complete;
  }

  /** Re-open the children of `parentId` (null = the root) that were open in
   *  `wasOpen`, reloading them 4 at a time, depth first. */
  private async reopen(id: Id, epoch: number, parentId: string | null, wasOpen: Set<string>): Promise<void> {
    const stale = (): boolean => !this.db.epochs.live(id, epoch) || this.db.selectedConnId !== id;
    if (stale()) return;
    const kids = (parentId === null ? this.db.schemaRoot : (this.db.childrenCache.get(parentId) ?? [])).filter(
      (kid) => kid.has_children && wasOpen.has(kid.id),
    );
    if (kids.length === 0) return;
    const nextExp = new Set(this.db.expanded);
    for (const kid of kids) nextExp.add(kid.id);
    this.db.expanded = nextExp;
    let cursor = 0;
    const worker = async (): Promise<void> => {
      while (cursor < kids.length && !stale()) {
        const kid = kids[cursor++];
        await this.loadChildren(id, kid.id);
        await this.reopen(id, epoch, kid.id, wasOpen);
      }
    };
    await Promise.all(Array.from({ length: Math.min(4, kids.length) }, worker));
  }

  /** Re-fetch a single node's branch without collapsing sibling schemas.
   *  Invalidates only `node.id` and its cached descendants, reloads `node.id`,
   *  and refreshes any still-present expanded descendants under it. */
  async refreshNode(node: SchemaNode): Promise<void> {
    const id = this.db.selectedConnId;
    if (!id || !node.has_children) return;
    const epoch = this.db.epochs.of(id);
    const stale = (): boolean => !this.db.epochs.live(id, epoch) || this.db.selectedConnId !== id;

    // Collect node.id and every cached descendant (by tree walk + path prefix).
    const toDrop = new Set<string>([node.id]);
    const queue: string[] = [node.id];
    while (queue.length > 0) {
      const cur = queue.pop()!;
      for (const child of this.db.childrenCache.get(cur) ?? []) {
        if (!toDrop.has(child.id)) {
          toDrop.add(child.id);
          queue.push(child.id);
        }
      }
    }
    const prefix = `${node.id}/`;
    for (const key of this.db.childrenCache.keys()) {
      if (key.startsWith(prefix)) toDrop.add(key);
    }

    const nextCache = new Map(this.db.childrenCache);
    for (const k of toDrop) nextCache.delete(k);
    this.db.childrenCache = nextCache;

    if (this.db.builderTablesCache.size > 0) {
      let builderChanged = false;
      const nextBuilder = new Map(this.db.builderTablesCache);
      for (const k of toDrop) {
        if (nextBuilder.delete(k)) builderChanged = true;
      }
      if (builderChanged) this.db.builderTablesCache = nextBuilder;
    }

    const prevExpanded = new Set<string>();
    for (const k of toDrop) {
      if (k !== node.id && this.db.expanded.has(k)) prevExpanded.add(k);
    }
    const nextExpanded = new Set(this.db.expanded);
    for (const k of prevExpanded) nextExpanded.delete(k);
    nextExpanded.add(node.id);
    this.db.expanded = nextExpanded;

    // Folder nodes (e.g. `db:shop/folder:tables`) don't prefix table paths
    // (`db:shop/table:orders`), so also invalidate the owning db prefix.
    const dropObjects = new Set(toDrop);
    const folderIdx = node.id.indexOf('/folder:');
    if (folderIdx > 0) dropObjects.add(node.id.slice(0, folderIdx));
    this.db.objects?.invalidatePaths?.(id, dropObjects);

    void this.db.refreshCompletions(id);
    await this.loadChildren(id, node.id);
    if (stale()) return;
    await this.reopen(id, epoch, node.id, prevExpanded);
  }

  // ── Tree expansion ──────────────────────────────────────────────────────

  isExpanded(nodeId: string): boolean {
    return this.db.expanded.has(nodeId);
  }
  childrenOf(nodeId: string): SchemaNode[] | undefined {
    return this.db.childrenCache.get(nodeId);
  }
  isLoadingNode(nodeId: string): boolean {
    return this.db.loadingNodes.has(nodeId);
  }

  /** Toggle/lazy-load a node's children. */
  async expand(node: SchemaNode, onError?: (reason: string) => void): Promise<void> {
    const id = this.db.selectedConnId;
    if (!id || !node.has_children) return;

    if (this.db.expanded.has(node.id)) {
      this.db.expanded.delete(node.id);
      this.db.expanded = new Set(this.db.expanded);
      return;
    }
    this.db.expanded.add(node.id);
    this.db.expanded = new Set(this.db.expanded);

    if (this.db.childrenCache.has(node.id)) return; // already loaded
    await this.loadChildren(id, node.id, onError);
  }

  /** Current prefix filter typed for a node (empty string when none). */
  nodeFilter(nodeId: string): string {
    return this.db.nodeFilters.get(nodeId) ?? '';
  }

  /**
   * Apply (or clear) a prefix filter on a node and reload its children. Used by
   * the Redis keyspace filter so huge databases load a narrowed, bounded set
   * instead of attempting to list every key.
   */
  async applyNodeFilter(node: SchemaNode, value: string): Promise<void> {
    const id = this.db.selectedConnId;
    if (!id) return;
    const v = value.trim();
    if (v) this.db.nodeFilters.set(node.id, v);
    else this.db.nodeFilters.delete(node.id);
    this.db.nodeFilters = new Map(this.db.nodeFilters);

    // Bust the cache and (re)load with the new filter; keep the node expanded.
    this.db.childrenCache.delete(node.id);
    this.db.childrenCache = new Map(this.db.childrenCache);
    this.db.expanded.add(node.id);
    this.db.expanded = new Set(this.db.expanded);
    await this.loadChildren(id, node.id);
  }

  /** Fetch a node's children (honouring any stored filter) into the cache. */
  /** Toggle sticky row estimates and drop the cache so the tree refetches. */
  setShowCounts(on: boolean): void {
    this.db.showCounts = on;
    saveFlag('db.showCounts', on);
    // Cached children were fetched without (or with) counts — drop the cache and
    // refetch what's on screen, or every expanded node would sit childless with
    // no spinner and no way to reload short of collapsing it by hand.
    this.db.childrenCache = new Map();
    const id = this.db.selectedConnId;
    if (!id) return;
    for (const nodeId of this.db.expanded) void this.loadChildren(id, nodeId);
  }

  /** Last failed server-side object search error, scoped to `objectSearchErrorQuery`. */
  objectSearchError = $state<string | null>(null);
  objectSearchErrorQuery = $state('');

  /**
   * Server-side object lookup. The tree's own filter only ever sees nodes that
   * are already loaded, so finding a table inside a never-opened schema has to
   * go to the catalog. A blank needle clears the hits instead of searching.
   */
  async searchObjects(q: string, schema?: string): Promise<void> {
    const connId = this.db.selectedConnId;
    const trimmed = q.trim();
    if (!connId || !trimmed) {
      this.objectSearchAbort?.abort();
      this.objectSearchAbort = null;
      this.objectSearchSeq++;
      this.db.objectSearchHits = null;
      this.db.objectSearching = false;
      this.db.objectSearchTruncated = false;
      this.db.objectSearchScanned = 0;
      this.objectSearchError = null;
      this.objectSearchErrorQuery = '';
      return;
    }
    const seq = ++this.objectSearchSeq;
    // A newer keystroke ABORTS the superseded catalog search instead of only
    // ignoring its answer (the daemon stops scanning a big catalog early).
    this.objectSearchAbort?.abort();
    const ac = (this.objectSearchAbort = new AbortController());
    this.db.objectSearching = true;
    this.objectSearchError = null;
    this.objectSearchErrorQuery = '';
    try {
      const r = await api.post<ObjectSearchResult>(
        `${this.db.connBase(connId)}/search-objects`,
        {
          q: trimmed,
          schema: this.db.objectSearchScope === 'schema' ? schema : undefined,
          scope: this.db.objectSearchScope,
        },
        ac.signal,
      );
      if (seq !== this.objectSearchSeq) return; // a newer keystroke won
      this.db.conn.touchActivity?.(connId);
      this.db.objectSearchHits = r.hits;
      this.db.objectSearchTruncated = r.truncated;
      this.db.objectSearchScanned = r.scanned;
      this.objectSearchError = null;
      this.objectSearchErrorQuery = '';
    } catch (e) {
      if (seq === this.objectSearchSeq && !isAbortError(e)) {
        // Keep hits null so SchemaTree renders an inline error with Retry
        // instead of masquerading as "0 matches".
        this.db.objectSearchHits = null;
        this.objectSearchError = loadErrorText(e);
        this.objectSearchErrorQuery = trimmed;
      }
    } finally {
      if (seq === this.objectSearchSeq) {
        this.db.objectSearching = false;
        this.objectSearchAbort = null;
      }
    }
  }

  clearObjectSearch(): void {
    this.objectSearchAbort?.abort();
    this.objectSearchAbort = null;
    this.objectSearchSeq++;
    this.db.objectSearchQuery = '';
    this.db.objectSearchHits = null;
    this.db.objectSearching = false;
    this.db.objectSearchTruncated = false;
    this.db.objectSearchScanned = 0;
    this.objectSearchError = null;
    this.objectSearchErrorQuery = '';
  }

  // ── Pinned tables: per connection, saved in localStorage, shown above the tree ──

  private pinKey(): string | null {
    return this.db.selectedConnId ? `otto_db_pins:${this.db.selectedConnId}` : null;
  }
  /** The selected connection's pinned objects, by name. */
  loadPins(): SchemaNode[] {
    const key = this.pinKey();
    if (!key) return [];
    try {
      const parsed = safeJsonParse<unknown>(localStorage.getItem(key), null);
      return Array.isArray(parsed) ? (parsed as SchemaNode[]) : [];
    } catch {
      return [];
    }
  }
  /** Pin or unpin `node`; returns the new list. */
  togglePin(node: SchemaNode): SchemaNode[] {
    const cur = this.loadPins();
    const next = cur.some((p) => p.id === node.id)
      ? cur.filter((p) => p.id !== node.id)
      : [...cur, { id: node.id, label: node.label, kind: node.kind, has_children: node.has_children }].sort((a, b) => SCHEMA_COLLATOR.compare(a.label, b.label));
    const key = this.pinKey();
    try {
      if (key) localStorage.setItem(key, JSON.stringify(next));
    } catch {
      /* preference only — losing it must not break the tree */
    }
    return next;
  }

  /** Open the branches down to `path` (loading them, folders included); true
   *  when it is in the tree. */
  async reveal(path: string, level: SchemaNode[] = this.db.schemaRoot): Promise<boolean> {
    const id = this.db.selectedConnId;
    if (!id) return false;
    if (level.some((n) => n.id === path)) return true;
    for (const n of level.filter((k) => k.has_children && (path.startsWith(`${k.id}/`) || k.kind === 'folder'))) {
      if (!this.db.childrenCache.has(n.id)) await this.loadChildren(id, n.id);
      if (await this.reveal(path, this.db.childrenCache.get(n.id) ?? [])) {
        this.db.expanded = new Set(this.db.expanded).add(n.id);
        return true;
      }
    }
    return false;
  }

  objectSearchSeq = 0;
  private objectSearchAbort: AbortController | null = null;
  /** The latest children request per node: an older answer that lands after a
   *  newer one (a refined Redis filter, Refresh pressed twice) is dropped. */
  private childrenSeq = new Map<string, number>();

  private async loadChildren(connId: string, nodeId: string, onError?: (reason: string) => void): Promise<void> {
    const epoch = this.db.epochs.of(connId);
    // The tree singletons (children/expanded/loading) always describe the
    // SELECTED connection — after any await, a completion for a connection
    // that was closed or switched away must not touch them.
    const ticket = (this.childrenSeq.get(nodeId) ?? 0) + 1;
    this.childrenSeq.set(nodeId, ticket);
    const stale = (): boolean =>
      !this.db.epochs.live(connId, epoch) || this.db.selectedConnId !== connId || this.childrenSeq.get(nodeId) !== ticket;
    this.db.loadingNodes.add(nodeId);
    this.db.loadingNodes = new Set(this.db.loadingNodes);
    try {
      const filter = this.db.nodeFilters.get(nodeId);
      const children = await api.post<SchemaNode[]>(`${this.db.connBase(connId)}/schema/children`, {
        path: nodeId,
        filter: filter || undefined,
        counts: this.db.showCounts || undefined,
      });
      if (stale()) return;
      this.db.conn.touchActivity?.(connId);
      this.db.childrenCache.set(nodeId, children);
      this.db.childrenCache = new Map(this.db.childrenCache);
    } catch (e) {
      if (stale()) return; // no toast / collapse for a dead view
      if (onError) onError(loadErrorText(e));
      else toastError('Couldn’t load children', e);
      this.db.expanded.delete(nodeId);
      this.db.expanded = new Set(this.db.expanded);
    } finally {
      if (!stale()) {
        this.db.loadingNodes.delete(nodeId);
        this.db.loadingNodes = new Set(this.db.loadingNodes);
      }
    }
  }

  /**
   * Fetch the relationship graph (ERD) for a schema/database: tables (with
   * columns + PK/FK flags) and the FK edges between them. Read-only; backed by
   * the same introspection the tree uses. `maxTables` caps the fan-out.
   */
  /** The ERD graph for `schema`. Null ONLY with no connection selected; a
   *  failed load throws so the diagram renders it inline with Retry — a null
   *  must never read as "No schema selected" (same rule as listBuilderTables). */
  async fetchSchemaGraph(schema: string, maxTables = 60): Promise<DbSchemaGraph | null> {
    const id = this.db.selectedConnId;
    if (!id) return null;
    const graph = await api.post<DbSchemaGraph>(`${this.db.connBase(id)}/schema-graph`, {
      schema,
      max_tables: maxTables,
    });
    this.db.conn.touchActivity?.(id);
    return graph;
  }

  // ── Builder catalog (full enumeration for the visual JOIN canvas) ────────

  /**
   * Flat list of databases for the active connection. Sourced from the schema
   * root (kind === 'database'). When the engine exposes no database level
   * (single implicit db), returns one empty entry so the palette still works.
   */
  async listBuilderDatabases(): Promise<{ name: string; path: string }[]> {
    const dbs = this.db.schemaRoot
      .filter((n) => n.kind === 'database')
      .map((n) => ({ name: n.label, path: n.id }));
    return dbs.length ? dbs : [{ name: '', path: '' }];
  }

  /**
   * Flat list of tables + views in a database, resolving any intermediate
   * Folder nodes (MySQL returns `folder:tables`/`folder:views`; ClickHouse
   * returns tables directly). Cached per db path.
   */
  /** The tables/views of `dbPath`, cached per path. THROWS on a failed load:
   *  the palette renders it inline with Retry and the import path names the
   *  database — an empty list must only ever mean "this database has none". */
  async listBuilderTables(dbPath: string): Promise<{ label: string; path: string; kind: string }[]> {
    const id = this.db.selectedConnId;
    if (!id) return [];
    const cached = this.db.builderTablesCache.get(dbPath);
    if (cached) return cached;
    const out: { label: string; path: string; kind: string }[] = [];
    const seen = new Set<string>();
    // For an empty implicit-db path, query the schema root's children path.
    const first = await api.post<SchemaNode[]>(`${this.db.connBase(id)}/schema/children`, {
      path: dbPath,
    });
    const folders = first.filter((n) => n.kind === 'folder');
    const folderKids = await Promise.all(
      folders.map((folder) =>
        api.post<SchemaNode[]>(`${this.db.connBase(id)}/schema/children`, { path: folder.id }),
      ),
    );
    const pushNode = (n: SchemaNode) => {
      if ((n.kind === 'table' || n.kind === 'view') && !seen.has(n.id)) {
        seen.add(n.id);
        out.push({ label: n.label, path: n.id, kind: n.kind });
      }
    };
    for (const node of first) {
      if (node.kind !== 'folder') pushNode(node);
    }
    for (const kids of folderKids) {
      for (const k of kids) pushNode(k);
    }
    out.sort((a, b) => SCHEMA_COLLATOR.compare(a.label, b.label));
    if (this.db.selectedConnId !== id) return out;
    this.db.builderTablesCache.set(dbPath, out);
    this.db.builderTablesCache = new Map(this.db.builderTablesCache);
    return out;
  }
}
