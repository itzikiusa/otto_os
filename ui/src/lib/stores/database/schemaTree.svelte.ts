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

/** The DatabaseStore members this part reads and calls (its whole contract with the façade). */
export type SchemaTreeHost = Pick<
  DatabaseStore,
  | 'activeDb'
  | 'builderTablesCache'
  | 'childrenCache'
  | 'conn'
  | 'connBase'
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
  | 'selectedConnId'
  | 'showCounts'
>;

export class DbSchemaTreeStore {
  private readonly db: SchemaTreeHost;
  constructor(db: SchemaTreeHost) {
    this.db = db;
  }

  async loadSchemaRoot(id: Id): Promise<void> {
    const epoch = this.db.epochs.of(id);
    this.db.schemaLoading = true;
    // Preserve any prior serverVersion/latency across a refresh's connecting dip.
    this.db.conn.mergeConnStatus(id, { phase: 'connecting', error: undefined });
    const started =
      typeof performance !== 'undefined' ? performance.now() : Date.now();
    try {
      const root = await api.get<SchemaNode[]>(`${this.db.connBase(id)}/schema`);
      // Closed mid-fetch: write NOTHING (a status merge would resurrect the
      // connStatus entry closeConnection just deleted).
      if (!this.db.epochs.live(id, epoch)) return;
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
      // Ready — record the schema round-trip as an immediate latency figure for
      // the health chip (no extra /db/test probe on open; explicit Test adds serverVersion).
      const now = typeof performance !== 'undefined' ? performance.now() : Date.now();
      this.db.conn.touchActivity?.(id);
      this.db.conn.mergeConnStatus(id, {
        phase: 'ready',
        error: undefined,
        latencyMs: Math.round(now - started),
      });
    } catch (e) {
      if (!this.db.epochs.live(id, epoch)) return; // closed tab: no status, no toast
      // A hard failure drops any stale health data (replace, not merge).
      // SchemaTree renders this phase inline ("Couldn’t connect" + Retry) — no
      // toast on top of it.
      this.db.conn.setConnStatus(id, { phase: 'error', error: loadErrorText(e) });
    } finally {
      // The singleton loading flag tracks the selected connection's tree.
      if (this.db.selectedConnId === id) this.db.schemaLoading = false;
    }
  }

  /** Re-fetch the schema root, clearing the children + completion + object caches. */
  async refreshSchema(): Promise<void> {
    if (!this.db.selectedConnId) return;
    this.db.childrenCache = new Map();
    this.db.builderTablesCache = new Map();
    this.db.expanded = new Set();
    this.db.objects?.invalidateCache?.(this.db.selectedConnId);
    // Clear the daemon's smart-completion snapshot too so suggestions reflect
    // the schema the user just refreshed (fire-and-forget; non-blocking).
    void this.db.refreshCompletions(this.db.selectedConnId);
    await this.loadSchemaRoot(this.db.selectedConnId);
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

    const runBounded = async <T>(items: readonly T[], limit: number, fn: (item: T) => Promise<void>): Promise<void> => {
      let cursor = 0;
      const worker = async (): Promise<void> => {
        while (cursor < items.length) {
          if (stale()) return;
          const next = items[cursor++];
          await fn(next);
        }
      };
      await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
    };

    const reloadExpanded = async (parentId: string): Promise<void> => {
      if (stale()) return;
      const kids = (this.db.childrenCache.get(parentId) ?? []).filter(
        (kid) => kid.has_children && prevExpanded.has(kid.id),
      );
      if (kids.length === 0) return;
      const nextExp = new Set(this.db.expanded);
      for (const kid of kids) nextExp.add(kid.id);
      this.db.expanded = nextExp;
      await runBounded(kids, 4, async (kid) => {
        if (stale()) return;
        await this.loadChildren(id, kid.id);
        if (!stale()) await reloadExpanded(kid.id);
      });
    };
    await reloadExpanded(node.id);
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
  async expand(node: SchemaNode): Promise<void> {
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
    await this.loadChildren(id, node.id);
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

  objectSearchSeq = 0;
  private objectSearchAbort: AbortController | null = null;

  private async loadChildren(connId: string, nodeId: string): Promise<void> {
    const epoch = this.db.epochs.of(connId);
    // The tree singletons (children/expanded/loading) always describe the
    // SELECTED connection — after any await, a completion for a connection
    // that was closed or switched away must not touch them.
    const stale = (): boolean => !this.db.epochs.live(connId, epoch) || this.db.selectedConnId !== connId;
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
      toastError('Couldn’t load children', e);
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
    for (const node of first) {
      if (node.kind === 'folder') {
        const kids = await api.post<SchemaNode[]>(`${this.db.connBase(id)}/schema/children`, {
          path: node.id,
        });
        for (const k of kids) {
          if ((k.kind === 'table' || k.kind === 'view') && !seen.has(k.id)) {
            seen.add(k.id);
            out.push({ label: k.label, path: k.id, kind: k.kind });
          }
        }
      } else if ((node.kind === 'table' || node.kind === 'view') && !seen.has(node.id)) {
        seen.add(node.id);
        out.push({ label: node.label, path: node.id, kind: node.kind });
      }
    }
    out.sort((a, b) => a.label.localeCompare(b.label));
    this.db.builderTablesCache.set(dbPath, out);
    this.db.builderTablesCache = new Map(this.db.builderTablesCache);
    return out;
  }
}
