// Database Explorer store — object operations from the schema tree: open an
// object in the Structure view, copy its CREATE statement, the table / Redis /
// collection actions of the tree's context menu (select, find, send to the
// editor, import into…), and the guarded truncate / drop. The DatabaseStore
// façade owns one instance as `objects` and delegates its public methods here.

import { api } from '../../api/client';
import type { Id, ObjectDetail, SchemaNode } from '../../api/types';
import { toasts } from '../../toast.svelte';
import { qualifiedName, quoteIdent, tableRefFromNodeId, type EngineLike } from '../../database/sql-dialect';
import { copyTextOrThrow } from '../../clipboard';
import { loadErrorText } from '../../loadError';
import { toastError } from '../../toastError';
import { confirmer } from '../../confirm.svelte';
import type { DatabaseStore } from '../database.svelte';

// Schema tree DDL (prepared in a query tab, never run) — pure, unit-tested.

/** Rename a table / view: MySQL and ClickHouse move it with RENAME TABLE
 *  (kept in its database), Postgres renames in place (the name is unqualified). */
export function renameTableSql(engine: EngineLike, ref: string, schema: string | null, name: string, view: boolean): string {
  if (engine === 'postgres') return `ALTER ${view ? 'VIEW' : 'TABLE'} ${ref} RENAME TO ${quoteIdent(engine, name)};`;
  return `RENAME TABLE ${ref} TO ${qualifiedName(engine, schema, name)};`;
}

/** Copy a table's structure (indexes, defaults, constraints where the engine
 *  copies them), with the row copy as a commented line to opt into. */
export function duplicateTableSql(engine: EngineLike, ref: string, schema: string | null, name: string): string {
  const to = qualifiedName(engine, schema, name);
  const create =
    engine === 'postgres'
      ? `CREATE TABLE ${to} (LIKE ${ref} INCLUDING ALL);`
      : engine === 'clickhouse'
        ? `CREATE TABLE ${to} AS ${ref};`
        : `CREATE TABLE ${to} LIKE ${ref};`;
  return `${create}\n-- Uncomment to copy the rows too:\n-- INSERT INTO ${to} SELECT * FROM ${ref};`;
}

/** CREATE / DROP of a database (a schema on Postgres, which cannot cross databases). */
export function databaseSql(engine: EngineLike, name: string, drop: boolean): string {
  return `${drop ? 'DROP' : 'CREATE'} ${engine === 'postgres' ? 'SCHEMA' : 'DATABASE'} ${quoteIdent(engine, name)};`;
}

const OBJECT_DETAIL_TTL_MS = 90_000;
const OBJECT_DETAIL_MAX_PER_CONN = 200;

/** The DatabaseStore members this part reads and calls (its whole contract with the façade). */
export type ObjectOpsHost = Pick<
  DatabaseStore,
  | 'conn'
  | 'connBase'
  | 'epochs'
  | 'importDialogOpen'
  | 'importTable'
  | 'newTab'
  | 'objectDetail'
  | 'objectError'
  | 'objectLoading'
  | 'runs'
  | 'selectedConn'
  | 'selectedConnId'
  | 'selectedObjectPath'
  | 'setActiveDb'
  | 'setMainTab'
  | 'switchTab'
  | 'tab'
  | 'tabs'
>;

export class DbObjectOpsStore {
  private readonly db: ObjectOpsHost;
  /** Target database/schema captured from the selected tree node when opening
   *  the Import dialog so imports never strip scope to the connection default (#61). */
  importNode: string | null = $state(null);
  /** Per-connection ObjectDetail cache (non-reactive; invalidated on refresh,
   *  DDL, close/reconnect, access epoch bump, or after OBJECT_DETAIL_TTL_MS). */
  private objectDetailCache = new Map<Id, Map<string, { detail: ObjectDetail; at: number; epoch: number }>>();
  /** In-flight `/object` requests keyed by `${connId}\0${epoch}\0${path}` for deduplication. */
  private objectDetailInFlight = new Map<string, Promise<ObjectDetail>>();

  constructor(db: ObjectOpsHost) {
    this.db = db;
  }

  /** Synchronous cache lookup for `path` on `connId` (defaults to selected).
   *  Returns `null` on miss, TTL expiry, or epoch mismatch. */
  peekObject(path: string, connId: Id | null = this.db.selectedConnId): ObjectDetail | null {
    if (!connId) return null;
    const map = this.objectDetailCache.get(connId);
    if (!map) return null;
    const entry = map.get(path);
    if (!entry) return null;
    if (entry.epoch !== this.db.epochs.of(connId) || Date.now() - entry.at >= OBJECT_DETAIL_TTL_MS) {
      map.delete(path);
      return null;
    }
    return entry.detail;
  }

  /** Invalidate cached object details: all connections when `connId` is omitted,
   *  one connection when `prefix` is omitted, or a path + its descendants. */
  invalidateCache(connId?: Id | null, prefix?: string): void {
    if (!connId) {
      this.objectDetailCache.clear();
      this.objectDetailInFlight.clear();
      return;
    }
    if (!prefix) {
      this.objectDetailCache.delete(connId);
      const keyPrefix = `${connId}\0`;
      for (const k of [...this.objectDetailInFlight.keys()]) {
        if (k.startsWith(keyPrefix)) this.objectDetailInFlight.delete(k);
      }
      return;
    }
    this.invalidatePaths(connId, [prefix]);
  }

  /** Invalidate a set of paths (and any cached descendants under them) for `connId`. */
  invalidatePaths(connId: Id, paths: Iterable<string>): void {
    const map = this.objectDetailCache.get(connId);
    const prefixes = [...paths];
    if (prefixes.length === 0) return;
    const matches = (path: string): boolean =>
      prefixes.some((p) => path === p || path.startsWith(`${p}/`));
    if (map) {
      for (const key of [...map.keys()]) {
        if (matches(key)) map.delete(key);
      }
    }
    const connPrefix = `${connId}\0`;
    for (const key of [...this.objectDetailInFlight.keys()]) {
      if (!key.startsWith(connPrefix)) continue;
      const sep = key.indexOf('\0', connPrefix.length);
      if (sep >= 0 && matches(key.slice(sep + 1))) this.objectDetailInFlight.delete(key);
    }
  }

  /** Fetch (or reuse cached / in-flight) object detail for `(id, path)`. */
  private loadObjectDetail(id: Id, path: string, opts?: { force?: boolean }): Promise<ObjectDetail> {
    if (!opts?.force) {
      const cached = this.peekObject(path, id);
      if (cached) return Promise.resolve(cached);
    }
    const epoch = this.db.epochs.of(id);
    const flightKey = `${id}\0${epoch}\0${path}`;
    if (!opts?.force) {
      const pending = this.objectDetailInFlight.get(flightKey);
      if (pending) return pending;
    }
    const promise = api
      .post<ObjectDetail>(`${this.db.connBase(id)}/object`, { path })
      .then((detail) => {
        // Refresh, DDL or a forced reload can supersede this request without
        // closing the connection. Do not repopulate the cache with stale keys.
        if (this.objectDetailInFlight.get(flightKey) === promise && this.db.epochs.live(id, epoch)) {
          this.db.conn?.touchActivity?.(id);
          let map = this.objectDetailCache.get(id);
          if (!map) {
            map = new Map();
            this.objectDetailCache.set(id, map);
          }
          if (map.size >= OBJECT_DETAIL_MAX_PER_CONN && !map.has(path)) {
            const oldest = map.keys().next().value;
            if (oldest !== undefined) map.delete(oldest);
          }
          map.set(path, { detail, at: Date.now(), epoch });
        }
        return detail;
      })
      .finally(() => {
        if (this.objectDetailInFlight.get(flightKey) === promise) {
          this.objectDetailInFlight.delete(flightKey);
        }
      });
    this.objectDetailInFlight.set(flightKey, promise);
    return promise;
  }

  /** Open an object (table/view/collection/key) → detail + Structure tab. */
  async openObject(node: SchemaNode): Promise<void> {
    const id = this.db.selectedConnId;
    if (!id) return;
    const epoch = this.db.epochs.of(id);
    const seq = ++this.objectOpenSeq;
    this.db.selectedObjectPath = node.id;
    this.db.objectError = null;
    this.db.setMainTab('structure');
    const cached = this.peekObject(node.id, id);
    if (cached) {
      this.db.objectDetail = cached;
      this.db.objectLoading = false;
      return;
    }
    this.db.objectLoading = true;
    this.db.objectDetail = null;
    // Stale when the connection was closed/switched, or another object was
    // opened while this fetch was in flight — the singletons moved on.
    const stale = (): boolean =>
      !this.db.epochs.live(id, epoch) ||
      this.db.selectedConnId !== id ||
      this.db.selectedObjectPath !== node.id;
    try {
      const detail = await this.loadObjectDetail(id, node.id);
      if (stale()) return;
      this.db.objectDetail = detail;
    } catch (e) {
      if (stale()) return;
      // Keep the failure visible in the Structure view (the toast fades and the
      // neutral "no object" empty state would misreport a load error).
      this.db.objectError = loadErrorText(e);
      toastError('Couldn’t load object', e);
    } finally {
      // A NEWER openObject owns the loading flag; anything else (including a
      // stale completion) must release it so no spinner runs forever.
      if (seq === this.objectOpenSeq) this.db.objectLoading = false;
    }
  }

  /** Schema tree "Insert row…": the uid of the query tab whose grid should
   *  open its insert UI once that tab's result arrives (one-shot; the grid
   *  clears it — see InsertRowHost). */
  pendingInsert: string | null = $state(null);

  /** Monotonic openObject sequence — the latest call owns `objectLoading`. */
  private objectOpenSeq = 0;

  /** Fetch object detail for an arbitrary table path (used by the builder,
   *  EditFlow, copyCreateStatement). Reuses per-connection cache + in-flight
   *  deduplication unless `opts.force` is set. */
  async fetchObject(path: string, opts?: { force?: boolean }): Promise<ObjectDetail | null> {
    const id = this.db.selectedConnId;
    if (!id) return null;
    try {
      return await this.loadObjectDetail(id, path, opts);
    } catch (e) {
      toastError('Couldn’t load object', e);
      return null;
    }
  }

  /** Copy a table/view's CREATE statement (the DDL the server already derives via
   *  `SHOW CREATE` for MySQL + ClickHouse) to the clipboard. */
  async copyCreateStatement(node: SchemaNode): Promise<void> {
    const detail = await this.fetchObject(node.id);
    const ddl = detail?.ddl?.trim();
    if (!ddl) {
      // For a routine we DID fetch (detail present) but got no body, MySQL blanked
      // the "Create …" column — that's a privilege limitation, not a bug. Say so.
      const isRoutine = detail?.kind === 'procedure' || detail?.kind === 'function';
      if (isRoutine) {
        toasts.error(
          'Definition not available',
          `MySQL returned no body for ${node.label} — the connected account likely lacks privilege to view routine definitions (needs SHOW_ROUTINE, or SELECT on the routine).`,
        );
      } else {
        toasts.error('Couldn’t build the create statement', `Otto couldn’t derive the DDL for ${node.label}.`);
      }
      return;
    }
    try {
      await copyTextOrThrow(ddl);
      toasts.success('Create statement copied', node.label);
    } catch {
      toasts.error('Couldn’t copy the create statement', 'Select the text and copy it manually.');
    }
  }

  /** The detail a background re-read put up. It is the object already on
   *  screen, so the Structure view keeps its column filter, its open sections
   *  and a half-filled index form. */
  quietDetail: ObjectDetail | null = null;

  /** The schema changed elsewhere: re-read the open object without a loading
   *  state; a failed read (it may be gone) keeps the last detail. */
  async refreshObjectQuietly(): Promise<void> {
    const id = this.db.selectedConnId, path = this.db.selectedObjectPath, before = this.db.objectDetail;
    if (!id || !path || !before) return;
    const epoch = this.db.epochs.of(id);
    try {
      const detail = await this.loadObjectDetail(id, path, { force: true });
      if (!this.db.epochs.live(id, epoch) || this.db.selectedConnId !== id) return;
      if (this.db.selectedObjectPath !== path || this.db.objectDetail !== before) return;
      if (JSON.stringify(detail) === JSON.stringify(before)) return;
      this.quietDetail = detail;
      this.db.objectDetail = detail;
    } catch {
      /* keep the last detail */
    }
  }

  /** Re-fetch the currently-open object's detail (e.g. after an import changes
   *  its row count). No-op when no object is open. */
  async refreshObject(): Promise<void> {
    const path = this.db.selectedObjectPath;
    if (!path) return;
    const detail = await this.fetchObject(path, { force: true });
    if (detail) this.db.objectDetail = detail;
  }

  // ── Table actions (schema-tree context menu) ──────────────────────────────

  /**
   * Build a qualified SQL table reference from a tree node id like
   * `db:configserver/table:props`, quoted for the selected connection's engine
   * (`"public"."orders"` on Postgres, backticks on MySQL / ClickHouse). Returns
   * the ref plus the raw parts, or null when the node isn't a SQL table/view.
   */
  tableRefFromNode(node: SchemaNode): { ref: string; db: string | null; table: string } | null {
    return tableRefFromNodeId(this.db.selectedConn?.kind, node.id);
  }

  /** Open a statement in a new query tab; optionally run it immediately. `node`
   *  scopes execution (e.g. a Redis keyspace `kdb:N` so the right DB is SELECTed). */
  async openInNewTab(
    sql: string,
    opts?: { run?: boolean; name?: string; node?: string; insert?: boolean },
  ): Promise<void> {
    this.db.newTab(sql);
    if (opts?.name) this.db.tab.name = opts.name;
    // Claimed by the NEW tab before it runs, so switching tabs mid-run can't
    // hand the insert form to another tab.
    if (opts?.insert) this.pendingInsert = this.db.tab.uid;
    if (opts?.run) await this.db.runs.runQuery(undefined, opts.node);
  }

  // ── Redis key actions ─────────────────────────────────────────────────────

  /** Split a Redis key node id `kdb:<n>/key:<fullkey>` into its keyspace + key.
   *  The key may itself contain ':' / '/', so we slice at the first `/key:`. */
  redisKeyParts(node: SchemaNode): { key: string; keyspace: string } | null {
    const i = node.id.indexOf('/key:');
    if (i < 0) return null;
    return { key: node.label, keyspace: node.id.slice(0, i) };
  }

  /** The correct read command for a Redis key, based on its value TYPE (carried
   *  in the node's `detail`). GET only works on strings — hashes need HGETALL,
   *  lists LRANGE, etc. (using GET on a hash is what returned `(nil)`). */
  redisReadCommand(type: string | undefined, key: string): string {
    const k = key === '' || /[\s"'\\]/.test(key) ? `"${key.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"` : key;
    switch ((type ?? '').toLowerCase()) {
      case 'hash':
        return `HGETALL ${k}`;
      case 'list':
        return `LRANGE ${k} 0 -1`;
      case 'set':
        return `SMEMBERS ${k}`;
      case 'zset':
        return `ZRANGE ${k} 0 -1 WITHSCORES`;
      case 'stream':
        return `XRANGE ${k} - +`;
      default:
        return `GET ${k}`;
    }
  }

  /** New tab with the type-correct read command for a Redis key, scoped to its
   *  keyspace; runs immediately unless `opts.run === false`. */
  async getRedisValue(node: SchemaNode, opts?: { run?: boolean }): Promise<void> {
    const r = this.redisKeyParts(node);
    if (!r) return;
    const cmd = this.redisReadCommand(node.detail, r.key);
    await this.openInNewTab(cmd, { run: opts?.run ?? true, name: r.key, node: r.keyspace });
  }

  /** Select Rows always opens a fresh tab. Start the query synchronously:
   * the grid can resolve edit keys after rows arrive, and ordering is opt-in. */
  async selectRows(node: SchemaNode): Promise<void> {
    const r = this.tableRefFromNode(node);
    if (r) await this.openInNewTab(`SELECT * FROM ${r.ref}`, { run: true, name: r.table });
  }

  /** A tree click reuses an exact preview, never a custom sort or filter. */
  async previewRows(node: SchemaNode): Promise<void> {
    const r = this.tableRefFromNode(node);
    if (!r) return;
    const sql = `SELECT * FROM ${r.ref}`;
    const i = this.db.tabs.findIndex((t) => t.statement === sql);
    this.db.setMainTab('query');
    if (i >= 0) this.db.switchTab(i);
    else await this.openInNewTab(sql, { run: true, name: r.table });
  }

  /** New tab: `SELECT * FROM <table>` without running (Send to SQL Editor). */
  async sendSelectToEditor(node: SchemaNode): Promise<void> {
    const r = this.tableRefFromNode(node);
    if (!r) return;
    await this.openInNewTab(`SELECT * FROM ${r.ref}`, { name: r.table });
  }

  /** Open the file→table Import dialog, prefilling the target table AND
   *  preserving the selected tree node's database/schema scope (#61). */
  openImportDialog(node?: SchemaNode): void {
    // Mongo tree nodes are collections (`coll:`), never `table:`/`view:` — the
    // SQL resolver can't match them, so the prefill was always empty there.
    const sqlRef = node ? this.tableRefFromNode(node) : null;
    const mongoRef = node ? this.collectionRefFromNode(node) : null;
    const targetDb = sqlRef?.db ?? mongoRef?.db ?? null;
    this.importNode = targetDb;
    if (targetDb) this.db.setActiveDb(targetDb);
    this.db.importTable = sqlRef?.table ?? mongoRef?.coll ?? '';
    this.db.importDialogOpen = true;
  }

  /** Resolve a Mongo collection node to its `{ db, coll }`. */
  collectionRefFromNode(node: SchemaNode): { db: string | null; coll: string } | null {
    const segs = node.id.split('/').map((s) => {
      const i = s.indexOf(':');
      return i < 0 ? ([s, ''] as const) : ([s.slice(0, i), s.slice(i + 1)] as const);
    });
    const find = (k: string) => segs.find(([kk]) => kk === k)?.[1];
    const coll = find('coll') ?? find('collection');
    if (!coll) return null;
    return { db: find('db') ?? null, coll };
  }

  /** New tab: `db.<coll>.find({})` scoped to the collection's database, then run. */
  async findRows(node: SchemaNode): Promise<void> {
    const r = this.collectionRefFromNode(node);
    if (!r) return;
    if (r.db) this.db.setActiveDb(r.db);
    await this.openInNewTab(`db.${r.coll}.find({})`, { run: true, name: r.coll });
  }

  /** Schema tree "Insert row…" / "Insert document…": open the table (or
   *  collection) in a new tab like Select / Find Rows, then ask that tab's
   *  grid to open its insert form once the result is in — the form derives
   *  its fields from the table's schema, so an empty table works too. */
  async insertRowInto(node: SchemaNode): Promise<void> {
    const coll = this.collectionRefFromNode(node);
    if (coll) {
      if (coll.db) this.db.setActiveDb(coll.db);
      await this.openInNewTab(`db.${coll.coll}.find({})`, { run: true, name: coll.coll, insert: true });
      return;
    }
    const r = this.tableRefFromNode(node);
    if (r) await this.openInNewTab(`SELECT * FROM ${r.ref}`, { run: true, name: r.table, insert: true });
  }

  /** New tab: `db.<coll>.find({})` without running (Send to editor). */
  async sendFindToEditor(node: SchemaNode): Promise<void> {
    const r = this.collectionRefFromNode(node);
    if (!r) return;
    if (r.db) this.db.setActiveDb(r.db);
    await this.openInNewTab(`db.${r.coll}.find({})`, { name: r.coll });
  }

  /** New tab pre-filled with a TRUNCATE — NOT run; the user reviews + runs it. */
  async truncateTable(node: SchemaNode): Promise<void> {
    const r = this.tableRefFromNode(node);
    if (!r) return;
    await this.openInNewTab(`TRUNCATE TABLE ${r.ref};`, { name: `TRUNCATE ${r.table}` });
    toasts.warn('Review before running', 'This will delete all rows. Press Run to apply.');
  }

  /** Ask for a name, then open the statement it makes in a new tab (NOT run). */
  private async prepareNamed(title: string, initial: string, tab: string, sql: (name: string) => string): Promise<void> {
    const connId = this.db.selectedConnId;
    const name = (await confirmer.promptText(title, { title, confirmLabel: 'Open in editor', initial }))?.trim();
    if (!name || this.db.selectedConnId !== connId) return;
    await this.openInNewTab(sql(name), { name: `${tab} ${name}` });
  }

  /** A Redis key as a command argument (quoted when it has spaces or quotes). */
  redisArg(key: string): string {
    return /\s|["']/.test(key) ? JSON.stringify(key) : key;
  }

  /** Tree "Set TTL…": prompt for seconds, then prepare EXPIRE (NOT run). */
  async redisSetTtl(node: SchemaNode): Promise<void> {
    const connId = this.db.selectedConnId;
    const secs = Number(
      (await confirmer.promptText(`Expiration in seconds for “${node.label}”`, { title: 'Prepare EXPIRE command', confirmLabel: 'Open in editor', placeholder: '3600' }))?.trim(),
    );
    if (this.db.selectedConnId !== connId) return;
    if (Number.isInteger(secs) && secs > 0) await this.openInNewTab(`EXPIRE ${this.redisArg(node.label)} ${secs}`, { name: `EXPIRE ${node.label}` });
  }

  /** Tree "Rename…": the engine's rename for a table or view. */
  async renameObject(node: SchemaNode): Promise<void> {
    const r = this.tableRefFromNode(node);
    const engine = this.db.selectedConn?.kind;
    if (r) await this.prepareNamed(`Rename ${r.table}`, r.table, 'RENAME', (n) => renameTableSql(engine, r.ref, r.db, n, node.kind === 'view'));
  }

  /** Tree "Duplicate…": a copy of a table's structure (the row copy is opt-in). */
  async duplicateTable(node: SchemaNode): Promise<void> {
    const r = this.tableRefFromNode(node);
    const engine = this.db.selectedConn?.kind;
    if (r) await this.prepareNamed(`Duplicate ${r.table}`, `${r.table}_copy`, 'COPY', (n) => duplicateTableSql(engine, r.ref, r.db, n));
  }

  /** "New database…" (a schema on Postgres), or the DROP of `name` — NOT run. */
  async databaseDdl(name: string | null): Promise<void> {
    const engine = this.db.selectedConn?.kind;
    const what = engine === 'postgres' ? 'schema' : 'database';
    if (name === null) return this.prepareNamed(`New ${what}`, '', 'CREATE', (n) => databaseSql(engine, n, false));
    await this.openInNewTab(databaseSql(engine, name, true), { name: `DROP ${name}` });
    toasts.warn('Review before running', `This will drop the ${what} ${name} and everything in it. Press Run to apply.`);
  }

  /** New tab pre-filled with a DROP — NOT run; the user reviews + runs it. */
  async dropObject(node: SchemaNode): Promise<void> {
    const r = this.tableRefFromNode(node);
    if (!r) return;
    const verb = node.kind === 'view' ? 'DROP VIEW' : 'DROP TABLE';
    await this.openInNewTab(`${verb} ${r.ref};`, { name: `DROP ${r.table}` });
    toasts.warn('Review before running', 'This will drop the object. Press Run to apply.');
  }
}
