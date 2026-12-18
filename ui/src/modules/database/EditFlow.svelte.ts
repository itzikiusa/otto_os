// Inline-edit flow for results views (drafts, delete/duplicate, CellViewer, DocEditor, ReviewModal).
// Plain prototype methods only — call as `() => flow.method()`.
import { untrack } from 'svelte';
import type { QueryResult, DbForeignKey, DbEngine, DbColumnDef } from '../../lib/api/types';
import { loadErrorText } from '../../lib/loadError';
import { toasts } from '../../lib/toast.svelte';
import { database } from '../../lib/stores/database.svelte';
import {
  cellStr, compactJson, copyWithToast, formatSql, isComplex, looksLikeSql,
  prettyJson, SET_EMPTY, SET_NULL,
} from './results-format';
import {
  adapterFor, type DiffLine, type EditCtx, type CellView, type EditTarget, type RowPatch, type TypedValue,
} from './edit-types';
import { editKey, parseSimpleSelect, qid, scopeDatabase, typedCellDraft, valueLiteral, whereByPk } from './edit-sql';
import { mongoCollectionForEdit, mongoStatementId } from './edit-mongo';
import { InsertFlow } from './insert-flow.svelte';
import { applyPatchAtPath, flattenPaths, valueKind } from '../../lib/jsonTree/expansion-plan';
import { cellDraftTyped, typedRaw, typedToJs } from './edit-typed';
import { draftError, emptyIsText, engineOwned, enumValues, isGenerated } from './edit-check';
import { toastError } from '../../lib/toastError';
import { affectedCheck, batchFailure, completedRows, reviewBatchSql, unmatchedReport, type BatchFailure } from './review-batch';
import { reconcileReviewDrafts, type ReviewTargetInfo } from './review-reconcile';
import { resolveDeleteTargets } from './delete-guard';
import { blobBase64, blobDraftError, blobForViewer, restoreBlobDraft, textBlobColumn } from '../../lib/database/blob-text';
import { plural } from '../../lib/plural';
import { safeJsonParseResult } from '../../lib/safeJson.ts';

export type { TypedKind, TypedValue, RowPatch, DiffLine } from './edit-types';
export { SET_NULL, SET_EMPTY } from './results-format';
export { typedRaw } from './edit-typed';

/** Everything the flow needs from ResultsGrid, pushed on every change. The
 *  arrays are replaced wholesale (never mutated in place), so they are held as
 *  `$state.raw` — no deep proxy over 100k rows. */
export interface EditFlowInputs {
  result: QueryResult | null;
  liveRows: unknown[][];
  statement: string | undefined;
  connectionId: string | null | undefined;
  /** The scope node the result RAN with (`undefined` = no query tab). */
  ranNode: string | null | undefined;
  engine: DbEngine | null;
  canModify: boolean;
  uniqueColNames: string[];
  mini: boolean;
  /** liveRows indices in the CURRENT visible (filtered + sorted) order —
   *  shift-click ranges and "select all in view" follow it. */
  viewOrder: number[];
  filterStale: boolean;
  /** Number of result sets in the batch (>1 = multi-statement, never editable). */
  resultCount: number;
}

export class EditFlow {
  // ── Inputs ─────────────────────────────────────────────────────────────────
  result: QueryResult | null = $state.raw(null);
  liveRows: unknown[][] = $state.raw([]);
  statement: string | undefined = $state.raw(undefined);
  connectionId: string | null | undefined = $state.raw(undefined);
  ranNode: string | null | undefined = $state.raw(undefined);
  engine: DbEngine | null = $state.raw(null);
  canModify: boolean = $state.raw(false);
  uniqueColNames: string[] = $state.raw([]);
  mini: boolean = $state.raw(false);
  viewOrder: number[] = $state.raw([]);
  filterStale = $state(false);
  resultCount: number = $state.raw(0);

  update(i: EditFlowInputs): void {
    this.result = i.result;
    this.liveRows = i.liveRows;
    this.statement = i.statement;
    this.connectionId = i.connectionId;
    this.ranNode = i.ranNode;
    this.engine = i.engine;
    this.canModify = i.canModify;
    this.uniqueColNames = i.uniqueColNames;
    this.mini = i.mini;
    this.viewOrder = i.viewOrder;
    this.filterStale = i.filterStale;
    this.resultCount = i.resultCount;
  }

  editDb: string | null = $state(null);
  editTable: string | null = $state(null);
  editPkCols: string[] = $state.raw([]); // pk column name(s) (when editable)
  editByUniqueKey: boolean = $state(false); // editPkCols is a unique NOT NULL index, not the PK
  editReason: string | null = $state(null);
  editFks: DbForeignKey[] = $state.raw([]);
  editSchema: DbColumnDef[] = $state.raw([]); private _schemaRef: DbColumnDef[] | null = null; private _schemaMap = new Map<string, DbColumnDef>(); private schemaCol(n: string | undefined): DbColumnDef | undefined { if (!n) return undefined; if (this._schemaRef !== this.editSchema) { this._schemaRef = this.editSchema; this._schemaMap = new Map(this.editSchema.map((c) => [c.name, c])); } return this._schemaMap.get(n); }
  private targetGen = 0;
  private deferredTarget = $state(false);
  private ensuring: Promise<boolean> | null = null;
  get hasDeferredTarget(): boolean { return this.deferredTarget && this.editTable === null; }

  readonly editable: boolean = $derived(this.canModify && this.editPkCols.length > 0 && this.editTable !== null);

  /** Target table/collection for "Copy as INSERT".
   *
   *  Deliberately NOT the same gate as `editable`. Editing needs a primary key
   *  because it has to TARGET an existing row; generating INSERTs only needs a
   *  name plus the values already on screen. Sharing the gate meant the action
   *  disappeared for every ClickHouse table whose `is_in_primary_key` doesn't
   *  resolve (Log/Memory engines, views) — and appeared on Mongo only to emit
   *  SQL. Resolved synchronously: no `object_detail` round-trip needed. */
  readonly copyTarget: { db: string | null; table: string } | null = $derived.by(() => {
    const sql = this.statement;
    const result = this.result;
    if (!sql || !this.connectionId || !result || result.columns.length === 0) return null;
    if (result.masked || result.cells_truncated) return null; // INSERTs of redacted placeholders = data loss
    if (this.engine === 'mongodb') {
      const coll = mongoCollectionForEdit(sql);
      return coll ? { db: this.ranDb(), table: coll } : null;
    }
    if (database.capabilities?.sql !== true) return null; // Redis etc.
    const parsed = parseSimpleSelect(sql, this.engine);
    if (!parsed) return null;
    // The database the rows CAME from — never "the first database in the
    // tree". Unknown → unqualified INSERTs, which run wherever the user runs them.
    const db = parsed.db ?? this.defaultSqlDb();
    return { db, table: parsed.table };
  });

  /** "Add row": the insert target + schema form (insert-flow.svelte.ts). */
  readonly insert: InsertFlow = new InsertFlow(this);
  /** The node every write and refresh of this result runs with: the scope it
   *  RAN with (the tab's `ran_node`, `null` included). Only without a query
   *  tab (`ranNode` undefined) is the selector's current value used. */
  scopeNode(): string | null {
    return this.ranNode === undefined ? database.activeDb || null : this.ranNode;
  }
  /** The database/schema the result ran against, if it ran scoped. */
  ranDb(): string | null {
    return scopeDatabase(this.scopeNode());
  }
  /** The database an UNQUALIFIED SQL table resolved in: the ran scope, else
   *  the profile's default database — what the server uses when no node is
   *  sent. Not for Postgres: its node is a schema and its default is the
   *  search_path, which the UI cannot know. `null` = unknown, so the caller
   *  refuses to edit rather than guess. */
  defaultSqlDb(): string | null {
    const ran = this.ranDb();
    if (ran) return ran;
    if (this.engine === 'postgres') return null;
    const conn = this.connectionId && this.connectionId === database.selectedConnId ? database.selectedConn : null;
    const p = conn?.params ?? {};
    const pick = (v: unknown): string | null => (typeof v === 'string' && v.trim() ? v.trim() : null);
    return pick(p.db) ?? pick(p.database);
  }

  async resolveTarget(allowFetch = true): Promise<void> {
    const gen = ++this.targetGen;
    const sql = this.statement;
    const conn = this.connectionId;
    const cols = this.result?.columns;
    this.editDb = null; this.editTable = null; this.editPkCols = []; this.editReason = null; this.editFks = []; this.editSchema = []; this.deferredTarget = false;
    if (!sql || !conn || !cols || cols.length === 0) return;

    // A multi-statement batch is never editable — the shown result set can't be
    // safely attributed to one statement's table (see parseSimpleSelect).
    if (this.resultCount > 1 || /;\s*\S/.test(sql.trim().replace(/;\s*$/, ''))) {
      this.editReason = 'Editing is unavailable for multi-statement batches.';
      return;
    }
    // Row/byte pagination preserves kept rows, but shortened cells are lossy:
    // never write their display placeholders back as stored values.
    if (this.result?.cells_truncated) {
      this.editReason = 'Editing is disabled because one or more values were shortened for display. Narrow the query or export the full values.';
      return;
    }
    // Never write masked placeholders or base64 Redis previews as literal data.
    if (this.engine === 'redis' && cols.some(c => c.binary))
      return void (this.editReason = 'Binary Redis values cannot be edited or deleted from the grid.');
    if (this.result?.masked) {
      this.editReason = 'Editing is disabled while server-side masking is applied.';
      return;
    }

    // Mongo and Redis resolve synchronously through their adapters (a Redis
    // "row" is one key); everything else needs the SQL capability.
    if (this.engine !== 'mongodb' && this.engine !== 'redis' && database.capabilities?.sql !== true) return;

    const r = adapterFor(this.engine).target(
      sql,
      cols.map((c) => c.name),
      // Mongo edits target the database the find RAN in, not the selector's
      // current value (switching the selector must not retarget an edit).
      { engine: this.engine, activeDb: this.ranDb() },
    );
    if (!r.target) {
      this.editReason = r.reason;
      return;
    }
    if (this.engine === 'mongodb' || this.engine === 'redis') {
      this.editTable = r.target.table;
      this.editPkCols = r.target.pkCols;
      this.editDb = r.target.db;
      this.editReason = null;
      return;
    }

    if (this.engine === 'clickhouse') {
      this.editReason = 'ClickHouse sorting keys do not uniquely identify rows. Copy as INSERT is available; row edits and deletes are disabled.';
      return;
    }

    // The database the rows came from: the SQL's own qualifier, else the scope
    // the query RAN with. Never guess (the old "first database in the tree"
    // fallback looked the key up — and generated fully qualified UPDATE /
    // DELETE / INSERT — against a different database).
    const dbName = r.target.db ?? this.defaultSqlDb();
    const table = r.target.table;
    if (!dbName) {
      this.editReason =
        this.engine === 'postgres'
          ? `Select a schema (or qualify the table as schema.${table}) and re-run the query to enable editing.`
          : `Select a database (or qualify the table as db.${table}) and re-run the query to enable editing.`;
      return;
    }
    const path = `db:${dbName}/table:${table}`;
    const cached = database.objects?.peekObject?.(path, conn) ?? null;
    if (!cached && !allowFetch) { this.deferredTarget = true; return; }
    const detail = cached ?? (await database.fetchObject(path));
    if (gen !== this.targetGen || !detail) return;
    const key = editKey(detail, cols, table);
    if ('reason' in key) return void (this.editReason = key.reason);
    this.editDb = dbName; this.editTable = table; this.editPkCols = key.cols; this.editByUniqueKey = key.unique;
    this.editFks = detail.foreign_keys ?? []; this.editSchema = detail.columns ?? []; this.editReason = null;
  }
  ensureTarget(): Promise<boolean> {
    if (this.editTable !== null) return Promise.resolve(true);
    if (!this.deferredTarget) return Promise.resolve(false);
    const result = this.result;
    return (this.ensuring ??= this.resolveTarget(true).then(() => this.result === result && this.editTable !== null).finally(() => { this.ensuring = null; }));
  }

  ctx(target: EditTarget): EditCtx {
    return {
      engine: this.engine,
      columns: this.result?.columns ?? [],
      liveRows: this.liveRows,
      target,
      qid: (s) => qid(this.engine, s),
    };
  }
  /** Context over the resolved EDIT target (null until one is resolved). */
  private editCtx(): EditCtx | null {
    if (!this.editTable) return null;
    return this.ctx({ db: this.editDb, table: this.editTable, pkCols: this.editPkCols });
  }

  // ── Inline editing ─────────────────────────────────────────────────────────
  // Edits are NOT applied directly. Committing a cell PARKS it as a pending
  // change (the cell renders the draft with a dirty marker) so several fields —
  // in one row or across rows — are prepared as ONE statement per row, every
  // changed column in a single SET/$set. "Review & apply" (the bar above the
  // footer) builds the statements and opens the "Review SQL" modal; nothing
  // runs until the user confirms there. After a successful run the grid
  // refreshes by re-running the active query, so values reflect the database
  // (no optimistic patching).
  editing: { rowIdx: number; colIdx: number; value: string } | null = $state(null);

  // Everything parked, keyed by liveRows index: whole-cell drafts (`cells`,
  // by column index — the grid / cell viewer) plus the Vertical editor's
  // dotted-path ops (`set` / `unset` / `rename`). The Maps are replaced
  // wholesale on every mutation (never mutated in place) so the runes notice.
  // Any upstream result change shifts the indexes, so pending edits are
  // cleared alongside the row selection (resetForResult).
  pending: Map<number, RowPatch> = $state(new Map());
  /** The cell drafts alone (row → col → raw draft) — what GridView /
   *  CellViewer read. A row with only path ops is present with an empty map,
   *  so `.size` still counts every pending row. */
  readonly pendingEdits: Map<number, Map<number, string>> = $derived(
    new Map([...this.pending].map(([r, p]) => [r, p.cells])),
  );
  readonly pendingCells: number = $derived(
    [...this.pending.values()].reduce(
      (n, p) => n + p.cells.size + p.set.size + p.unset.size + p.rename.size,
      0,
    ),
  );

  pendingValue(rowIdx: number, colIdx: number): string | undefined {
    return this.pending.get(rowIdx)?.cells.get(colIdx);
  }
  discardPending(): void { this.setPending(new Map()); }
  // ⌘Z / ⇧⌘Z: every draft change replaces `pending` wholesale, so one step back is the Map before it.
  private undoStack: Map<number, RowPatch>[] = []; private redoStack: Map<number, RowPatch>[] = []; private batching = false;
  private record(before: Map<number, RowPatch>): void { this.undoStack = [...this.undoStack.slice(-99), before]; this.redoStack = []; }
  private setPending(next: Map<number, RowPatch>): void { if (!this.batching) this.record(this.pending); this.pending = next; }
  /** Step back (-1) or forward (1) through the drafts; false when there is no step. */
  undoRedo(dir: -1 | 1): boolean { const [from, to] = dir < 0 ? [this.undoStack, this.redoStack] : [this.redoStack, this.undoStack]; const m = from.pop(); if (m) { to.push(this.pending); this.pending = m; } return !!m; }
  /** Run `fn` as ONE undo step (a paste parks many cells). */
  batchEdits(fn: () => void): void { const before = this.pending; this.batching = true; try { fn(); } finally { this.batching = false; } if (this.pending !== before) this.record(before); }
  /** The grid's view state is being parked (tab/view switch, unmount): a
   *  half-typed, changed cell draft becomes a pending change, not lost. */
  parkDraft(): Map<number, RowPatch> { const e = this.editing; if (e && this.liveRows[e.rowIdx]) this.commitEdit(); this.editing = null; return this.pending; }

  /** Copy-on-write edit of one row's patch; an emptied patch drops the row. */
  private withRow(rowIdx: number, edit: (p: RowPatch) => void): void {
    const cur = this.pending.get(rowIdx);
    const p: RowPatch = {
      cells: new Map(cur?.cells),
      set: new Map(cur?.set),
      unset: new Set(cur?.unset),
      rename: new Map(cur?.rename),
    };
    edit(p);
    const next = new Map(this.pending);
    if (p.cells.size + p.set.size + p.unset.size + p.rename.size === 0) next.delete(rowIdx);
    else next.set(rowIdx, p);
    this.setPending(next);
  }

  /** Park a value directly (context menu Set NULL / Set empty) — review-gated like a typed draft. */
  parkValue(rowIdx: number, colIdx: number, value: string): void {
    if (!this.isEditableCell(colIdx)) return; // PK / binary / read-only: every draft entry re-checks here
    this.withRow(rowIdx, (p) => {
      this.dropOverlapping(p, this.columnPath(colIdx) ?? '');
      p.cells.set(colIdx, value);
    });
  }

  /** Revert a single parked cell edit back to its original loaded value. */
  revertCell(rowIdx: number, colIdx: number): void {
    this.withRow(rowIdx, (p) => {
      p.cells.delete(colIdx);
    });
  }

  isEditableCell(colIdx: number): boolean { return this.canEditColumn(colIdx, false); }
  private canEditColumn(colIdx: number, blob: boolean): boolean {
    if (!this.editable) return false;
    const col = this.result?.columns[colIdx];
    if (this.engine === 'mongodb' && (col?.name.includes('.') || col?.name.startsWith('$'))) return false;
    if (blob && (!textBlobColumn(col) || this.result?.masked || this.result?.cells_truncated || !['mysql', 'postgres'].includes(this.engine ?? ''))) return false;
    if (col?.name && this.editSchema.some((s) => s.name === col.name && isGenerated(s))) return false; // the engine computes it (C-275)
    return !!col?.name && (blob || !col.binary) && (!this.editPkCols.includes(col.name) || (this.engine === 'mongodb' && col.name === '_id'));
  }

  beginEdit(rowIdx: number, colIdx: number, seed?: string, bulk: { rowIdx: number; colIdx: number }[] | null = null): void {
    this.bulk = null;
    if (!this.editable && this.deferredTarget && this.canModify && !this.reviewSql) {
      void this.ensureTarget().then((ok) => { if (ok) this.beginEdit(rowIdx, colIdx, seed, bulk); });
      return;
    }
    if (!this.isEditableCell(colIdx) || this.reviewSql) return;
    const parked = this.pendingValue(rowIdx, colIdx);
    const draft = parked === SET_NULL || parked === SET_EMPTY ? '' : parked;
    const v = this.liveRows[rowIdx]?.[colIdx];
    const value = seed ?? draft ?? (v === null || v === undefined ? '' : cellStr(v));
    if (!/[\r\n]/.test(value)) return void ([this.editing, this.bulk] = [{ rowIdx, colIdx, value }, bulk]);
    this.openCell(v, rowIdx, colIdx);
    this.startViewerEdit(value);
  }
  cancelEdit(): void { [this.editing, this.editError, this.bulk] = [null, null, null]; }

  /** Park the in-progress cell edit as a pending change. A draft that matches
   * the stored value again un-parks the cell. The statement is built later, in
   * `reviewPending` — every parked column of a row in ONE UPDATE / updateOne.
   * A value the column can't hold keeps the editor open (`editError`) and
   * returns false; an emptied NOT NULL text cell parks '' (C-273, C-274). */
  commitEdit(): boolean {
    if (!this.editing || !this.result || !this.editTable || this.editPkCols.length === 0 || !this.isEditableCell(this.editing.colIdx)) {
      this.editing = null;
      return false;
    }
    const bulk = this.bulk;
    this.bulk = null;
    if (bulk && bulk.length > 1) { const v = this.editing.value; return this.parkCells(bulk.map((c) => ({ ...c, value: v || null }))) < bulk.length; }
    const { rowIdx, colIdx } = this.editing;
    const col = this.result.columns[colIdx];
    const def = this.schemaCol(col.name);
    this.editError = draftError(this.editing.value, col.type_hint, def);
    if (this.editError) { if (!this.batching) toasts.warn(`${col.name}: ${this.editError}`, 'Fix the value or press Esc to cancel.'); return false; }
    const prev = this.liveRows[rowIdx][colIdx];
    const prevStr = prev === null || prev === undefined ? '' : cellStr(prev);
    const value = this.editing.value === '' && prevStr !== '' && emptyIsText(col.type_hint, def) ? SET_EMPTY : this.editing.value;
    this.withRow(rowIdx, (p) => {
      // A whole-cell draft supersedes any path op parked inside that column.
      const replaced = this.dropOverlapping(p, this.columnPath(colIdx) ?? '');
      if (replaced.length) toasts.info('Replaced the pending change', `on ${replaced.join(', ')}`);
      if (value === prevStr) p.cells.delete(colIdx);
      else p.cells.set(colIdx, value);
    });
    this.editing = null;
    return true;
  }
  editError: string | null = $state(null);
  /** Cells an edit opened over a range writes to (C-279): the committed value lands in all of them. */
  bulk: { rowIdx: number; colIdx: number }[] | null = null;
  /** Park one value per cell (paste, bulk edit, fill, Delete) as ONE undo step — null is NULL, '' the empty string
   *  (a NOT NULL text column takes ''). Each goes through commitEdit's checks; returns how many were refused. */
  parkCells(cells: readonly { rowIdx: number; colIdx: number; value: string | null }[]): number {
    let bad = 0;
    this.batchEdits(() => { for (const c of cells) { this.editing = { rowIdx: c.rowIdx, colIdx: c.colIdx, value: c.value === null ? '' : c.value || SET_EMPTY }; if (!this.commitEdit()) bad++; } });
    [this.editing, this.editError] = [null, null];
    if (bad) toasts.warn(`${bad} of ${plural(cells.length, 'cell')} left unchanged`, 'Their column refused the value (type, NOT NULL, key or read-only).');
    return bad;
  }
  /** What a cell shows now as text: its parked draft, else the stored value (null = NULL). */
  shownText(c: { rowIdx: number; colIdx: number }): string | null { const d = this.pendingValue(c.rowIdx, c.colIdx), v = this.liveRows[c.rowIdx]?.[c.colIdx]; return d === SET_NULL || d === '' ? null : d === SET_EMPTY ? '' : (d ?? (v === null || v === undefined ? null : cellStr(v))); }
  /** Members of an ENUM / SET column — the inline editor offers them (C-282). */
  enumOf(colIdx: number): string[] | null { return enumValues(this.schemaCol(this.result?.columns[colIdx]?.name)?.data_type); }

  // ── Path-level editing (Vertical view) ─────────────────────────────────────
  // Paths are dotted and relative to the row (`items.0.qty`); a top-level path
  // is the column name. Mongo parks them as `$set` / `$unset` / `$rename` ops
  // on the row (one updateOne per row, alongside any cell drafts). SQL engines
  // have no path ops: a top-level path IS the cell (beginEdit/commitEdit), and
  // a path inside a JSON column is applied to the column's value client-side
  // and parked as a whole-cell draft — one `UPDATE … SET col = '<json>'`, the
  // same statement the grid produces, never a second write path.
  //
  // Conflict rules at park time: a path that is being renamed can't be edited
  // ("rename it first"); an op on `a` and one on `a.b` can't coexist (Mongo
  // rejects the update) — the later action replaces the earlier, with a toast.

  /** The column's real name (path root) for a column index. */
  private columnPath(colIdx: number): string | null {
    return this.result?.columns[colIdx]?.name ?? null;
  }
  /** Column index a dotted path belongs to (its first segment). */
  private columnOfPath(path: string): number {
    const root = path.split('.')[0];
    return this.result?.columns.findIndex((c) => c.name === root) ?? -1;
  }
  private static overlaps(a: string, b: string): boolean {
    return a === b || a.startsWith(b + '.') || b.startsWith(a + '.');
  }
  /** Remove every set/unset/cell op at, above or below `path`; returns the
   *  paths that were dropped (for the "replaced" toast). Renames are left
   *  alone — `renameBlocks` rejects the edit before this runs. */
  private dropOverlapping(p: RowPatch, path: string): string[] {
    const dropped: string[] = [];
    for (const k of [...p.set.keys()]) {
      if (EditFlow.overlaps(k, path)) {
        p.set.delete(k);
        dropped.push(k);
      }
    }
    for (const k of [...p.unset]) {
      if (EditFlow.overlaps(k, path)) {
        p.unset.delete(k);
        dropped.push(k);
      }
    }
    for (const ci of [...p.cells.keys()]) {
      const name = this.columnPath(ci);
      if (name !== null && EditFlow.overlaps(name, path)) {
        p.cells.delete(ci);
        dropped.push(name);
      }
    }
    return dropped.filter((d) => d !== path);
  }
  /** True (with a toast) when a pending rename touches `path` — either side. */
  private renameBlocks(p: RowPatch, path: string): boolean {
    for (const [from, to] of p.rename) {
      if (EditFlow.overlaps(from, path) || EditFlow.overlaps(to, path)) {
        toasts.warn('Field is being renamed', `Rename it first, then edit ${to} — or discard the pending change`);
        return true;
      }
    }
    return false;
  }
  /** `colIdx === -1` is a NEW top-level field (Mongo only — a SQL row can't
   *  grow a column); otherwise the column must be editable (not the key). */
  private canEditPath(rowIdx: number, colIdx: number, path: string): boolean {
    if (!this.result || !this.editable || this.reviewSql || rowIdx < 0 || rowIdx >= this.liveRows.length) return false;
    if (colIdx === -1) return this.engine === 'mongodb' && !path.includes('.') && !this.editPkCols.includes(path);
    const col = this.columnPath(colIdx);
    return col !== null && (path === col || path.startsWith(col + '.')) && this.isEditableCell(colIdx);
  }

  /** The Vertical view's inline editor — one open at a time, like `editing`. */
  pathEditing: { rowIdx: number; colIdx: number; path: string } | null = $state(null);
  beginPathEdit(rowIdx: number, colIdx: number, path: string): void {
    if (!this.editable && this.deferredTarget && this.canModify && !this.reviewSql) {
      void this.ensureTarget().then((ok) => { if (ok) this.beginPathEdit(rowIdx, colIdx, path); });
      return;
    }
    if (!this.canEditPath(rowIdx, colIdx, path)) return;
    this.pathEditing = { rowIdx, colIdx, path };
  }
  cancelPathEdit(): void {
    this.pathEditing = null;
  }
  /** Pending `$set` entries DIRECTLY under `parentPath` ('' = the row root),
   *  as `[key, value]` — the tree renders the ones that don't exist yet. */
  pendingSetUnder(rowIdx: number, parentPath: string): [string, TypedValue][] {
    const p = this.pending.get(rowIdx);
    if (!p) return [];
    const out: [string, TypedValue][] = [];
    for (const [path, tv] of p.set) {
      if (parentPath === '') {
        if (!path.includes('.')) out.push([path, tv]);
      } else if (path.startsWith(parentPath + '.') && !path.slice(parentPath.length + 1).includes('.')) {
        out.push([path.slice(parentPath.length + 1), tv]);
      }
    }
    return out;
  }
  /** The column value a SQL nested edit applies to: an already-parked draft
   *  (so successive nested edits accumulate in one UPDATE) or the live value. */
  private sqlColumnBase(rowIdx: number, colIdx: number): unknown {
    const draft = this.pendingValue(rowIdx, colIdx);
    if (draft !== undefined && draft !== SET_NULL && draft !== SET_EMPTY) {
      const parsed = safeJsonParseResult<unknown>(draft);
      if (parsed.ok) return parsed.value;
    }
    // applyPatchAtPath structuredClones this base, which throws on a `$state`
    // proxy — snapshot first so a reactive row value can never reach it.
    return $state.snapshot(this.liveRows[rowIdx]?.[colIdx]);
  }
  /** Park a whole-column draft for a SQL JSON edit through commitEdit (so the
   *  no-change check un-parks a value edited back to what is stored). */
  private parkSqlColumn(rowIdx: number, colIdx: number, next: unknown): void {
    const live = this.liveRows[rowIdx]?.[colIdx];
    const same = compactJson(next ?? null) === compactJson(live ?? null);
    this.editing = {
      rowIdx,
      colIdx,
      value: same
        ? live === null || live === undefined
          ? ''
          : cellStr(live)
        : next === null || next === undefined
          ? SET_NULL
          : isComplex(next)
            ? compactJson(next)
            : String(next),
    };
    this.commitEdit();
  }

  /** Park a typed value at a dotted path. */
  parkPath(rowIdx: number, colIdx: number, path: string, tv: TypedValue): void {
    this.pathEditing = null;
    if (!this.canEditPath(rowIdx, colIdx, path)) return;
    const col = this.columnPath(colIdx);
    if (this.engine !== 'mongodb' && col !== null) {
      if (path === col) {
        this.editing = { rowIdx, colIdx, value: typedCellDraft(this.engine, tv) };
        this.commitEdit();
        return;
      }
      const rest = path.slice(col.length + 1);
      this.parkSqlColumn(rowIdx, colIdx, applyPatchAtPath(this.sqlColumnBase(rowIdx, colIdx), rest, 'set', typedToJs(tv)));
      return;
    }
    const live = this.liveValueAt(rowIdx, path);
    const unchanged = live !== undefined && valueKind(live) === tv.kind && typedRaw(live) === tv.raw;
    this.withRow(rowIdx, (p) => {
      if (this.renameBlocks(p, path)) return;
      const replaced = this.dropOverlapping(p, path);
      if (replaced.length) toasts.info('Replaced the pending change', `on ${replaced.join(', ')}`);
      // Edited back to the stored value → un-park (like a cell draft).
      if (!unchanged) p.set.set(path, tv);
    });
  }

  /** Park a field removal (`$unset`; SQL: only inside a JSON column). */
  unsetPath(rowIdx: number, colIdx: number, path: string): void {
    this.pathEditing = null;
    if (!this.canEditPath(rowIdx, colIdx, path)) return;
    const col = this.columnPath(colIdx);
    if (this.engine !== 'mongodb' && col !== null) {
      if (path === col) {
        toasts.warn('Columns can’t be removed from a row', 'Set the value to NULL instead');
        return;
      }
      const rest = path.slice(col.length + 1);
      this.parkSqlColumn(rowIdx, colIdx, applyPatchAtPath(this.sqlColumnBase(rowIdx, colIdx), rest, 'unset'));
      return;
    }
    // A field that only exists as a pending `$set` (added here) just goes away.
    const exists = this.liveValueAt(rowIdx, path) !== undefined;
    this.withRow(rowIdx, (p) => {
      if (this.renameBlocks(p, path)) return;
      const replaced = this.dropOverlapping(p, path);
      if (replaced.length && exists) toasts.info('Replaced the pending change', `on ${replaced.join(', ')}`);
      if (exists) p.unset.add(path);
    });
  }

  /** Park a field rename (`$rename` old → new; SQL: only inside a JSON column).
   *  `newPath` is the full dotted path of the new name (same parent). */
  renamePath(rowIdx: number, colIdx: number, oldPath: string, newPath: string): void {
    this.pathEditing = null;
    if (!this.canEditPath(rowIdx, colIdx, oldPath) || oldPath === newPath || !newPath) return;
    const col = this.columnPath(colIdx);
    if (this.engine !== 'mongodb' && col !== null) {
      if (oldPath === col) {
        toasts.warn('Columns can’t be renamed from a row', 'Use the table designer');
        return;
      }
      const rest = oldPath.slice(col.length + 1);
      const restNew = newPath.slice(col.length + 1);
      this.parkSqlColumn(
        rowIdx,
        colIdx,
        applyPatchAtPath(this.sqlColumnBase(rowIdx, colIdx), rest, 'rename', undefined, restNew),
      );
      return;
    }
    if (/(^|\.)\d+(\.|$)/.test(oldPath) || /(^|\.)\d+(\.|$)/.test(newPath)) {
      toasts.warn('Can’t rename inside an array', '$rename does not traverse array elements');
      return;
    }
    this.withRow(rowIdx, (p) => {
      // Any other pending op touching either side must go first — Mongo
      // rejects a $rename that conflicts with a $set/$unset in the same update.
      const busy = [...p.set.keys(), ...p.unset, ...[...p.cells.keys()].map((ci) => this.columnPath(ci) ?? '')].find(
        (k) => EditFlow.overlaps(k, oldPath) || EditFlow.overlaps(k, newPath),
      );
      if (busy !== undefined) {
        toasts.warn('Field has a pending change', `Review or discard the change on ${busy} before renaming`);
        return;
      }
      for (const [from, to] of [...p.rename]) {
        if (from === oldPath || to === oldPath || to === newPath) p.rename.delete(from); // later wins
      }
      p.rename.set(oldPath, newPath);
    });
  }

  /** The stored value at a dotted path of a row (undefined when absent). */
  private liveValueAt(rowIdx: number, path: string): unknown {
    const ci = this.columnOfPath(path);
    if (ci < 0) return undefined;
    const [, ...rest] = path.split('.');
    let cur: unknown = this.liveRows[rowIdx]?.[ci];
    for (const seg of rest) {
      if (cur === null || typeof cur !== 'object') return undefined;
      cur = (cur as Record<string, unknown>)[seg];
    }
    return cur;
  }

  /** What is parked at exactly `path` on a row: a typed value (a path `$set`,
   *  or a top-level cell draft in typed form), `'unset'`, `{ renamedTo }`, or
   *  undefined. `colIdx` disambiguates duplicate column names. */
  pendingAt(rowIdx: number, path: string, colIdx?: number): TypedValue | 'unset' | { renamedTo: string } | undefined {
    const p = this.pending.get(rowIdx);
    if (!p) return undefined;
    const tv = p.set.get(path);
    if (tv) return tv;
    if (p.unset.has(path)) return 'unset';
    const to = p.rename.get(path);
    if (to !== undefined) return { renamedTo: to };
    if (!path.includes('.')) {
      const ci = colIdx ?? this.columnOfPath(path);
      const raw = p.cells.get(ci);
      if (raw !== undefined) return cellDraftTyped(raw, this.liveRows[rowIdx]?.[ci]);
    }
    return undefined;
  }
  /** True when any op is parked at or BELOW `path` (a container row / grid
   *  cell with a nested change inside it). */
  hasPendingUnder(rowIdx: number, path: string): boolean {
    const p = this.pending.get(rowIdx);
    if (!p) return false;
    const under = (k: string): boolean => k === path || k.startsWith(path + '.');
    for (const k of p.set.keys()) if (under(k)) return true;
    for (const k of p.unset) if (under(k)) return true;
    for (const k of p.rename.keys()) if (under(k)) return true;
    for (const ci of p.cells.keys()) {
      const name = this.columnPath(ci);
      if (name !== null && under(name)) return true;
    }
    return false;
  }

  /** Build ONE statement per pending row — every parked column in a single
   * SET (`$set` for Mongo; ClickHouse uses `ALTER TABLE … UPDATE`, a mutation)
   * — and open the review modal. Multiple rows become a multi-statement batch
   * (each driver splits and runs them in order). */
  reviewPending(): void {
    if (!this.result || !this.editTable || this.pending.size === 0) return;
    const ctx = this.editCtx();
    if (!ctx) return;
    const rows = [...this.pending.entries()]
      .sort((a, b) => a[0] - b[0])
      .map(([rowIdx, patch]) => ({ rowIdx, patch }));
    const built = adapterFor(this.engine).buildUpdate(rows, ctx);
    if (built) this.openReview(built.title, built.sql, built.diff, this.pending, built.stmtRows, built.undoSql);
  }

  /** Build an INSERT / insertOne cloning a row (identity omitted so it
   * regenerates) and open the review modal. */
  duplicateRow(rowIdx: number): void {
    if (!this.result || !this.editTable || this.editPkCols.length === 0) return;
    const ctx = this.editCtx();
    if (!ctx) return;
    const built = adapterFor(this.engine).buildDuplicate(rowIdx, this.editSchema.length ? { ...ctx, owned: engineOwned(this.editSchema) } : ctx);
    if (built) this.openReview(built.title, built.sql);
  }

  onEditKeydown(e: KeyboardEvent): void {
    if (e.key === 'Enter') {
      e.preventDefault();
      this.commitEdit();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      this.cancelEdit();
    }
  }

  // ── Review-SQL modal (shared by cell edits + row duplication) ──────────────
  // The textarea is the source of truth for what runs.
  /** `undo`: the statement that puts the loaded values back (C-286) — offered for copying, never run by itself. */
  reviewSql: { title: string; sql: string; diff?: DiffLine[]; target?: ReviewTargetInfo; undo?: string; stale?: boolean } | null = $state(null);
  runningReview: boolean = $state(false);
  /** Drafts already written, shown until the refresh lands (see runReview). */
  applied: ReadonlySet<RowPatch> | null = null;
  private reviewCovers: ReadonlyMap<number, RowPatch> | null = null;
  private reviewStmtRows: { sql: string; rows: readonly number[] } | null = null;
  reviewError: string | null = $state(null);

  openReview(title: string, sql: string, diff?: DiffLine[], covers: ReadonlyMap<number, RowPatch> | null = null,
    stmtRows: readonly number[] | null = null, undo?: string | null): void {
    const conn = database.connections?.find((c) => c.id === this.connectionId) ?? database.selectedConn;
    const target: ReviewTargetInfo = {
      connId: this.connectionId ?? null,
      connName: conn?.name ?? 'this connection',
      environment: conn?.environment ?? null,
      readOnly: conn?.read_only ?? false,
      scope: this.scopeNode() ?? null,
    };
    this.reviewSql = { title, sql, diff, target, undo: undo || undefined };
    this.reviewCovers = covers;
    this.reviewStmtRows = covers && stmtRows ? { sql, rows: stmtRows } : null;
    this.reviewError = null;
  }
  /** The modal's textarea is controlled — it writes back through here. */
  setReviewSql(sql: string): void {
    if (this.reviewSql) this.reviewSql.sql = sql;
  }
  closeReview(): void {
    if (this.runningReview) return;
    this.reviewSql = null;
    this.reviewError = null;
  }
  /** Drop the drafts a successful edit review wrote (see {@link reviewCovers});
   *  `only` limits it to the rows a partly-failed batch did write. */
  private clearCoveredDrafts(only?: ReadonlySet<number>, finish = false): void {
    const covers = this.reviewCovers;
    if (!only || finish) {
      this.reviewCovers = null;
      this.reviewStmtRows = null;
    }
    if (!covers?.size) return;
    const next = new Map(this.pending);
    for (const [row, patch] of covers) {
      if (only && !only.has(row)) continue;
      if (next.get(row) === patch) next.delete(row);
    }
    if (next.size !== this.pending.size) [this.pending, this.undoStack, this.redoStack] = [next, [], []]; // undo must not re-park written drafts
  }

  /** A batch that stopped on an error answered 200: name the statement, say
   *  what was (not) written, clear only the drafts whose statements completed,
   *  and keep the modal open for a fix and retry. */
  private reportPartialReview(failure: BatchFailure, atomic: boolean, ranSql: string, unmatched: number[] = []): void {
    const stmtRows = this.reviewStmtRows?.sql === ranSql ? this.reviewStmtRows.rows : null;
    const where = failure.statement ? `\nFailed statement: ${failure.statement}` : '';
    let written: string;
    if (atomic) {
      written = 'Nothing was written — the batch ran in one transaction and was rolled back.';
    } else if (failure.completed === 0) {
      written = 'Nothing was written — the first statement failed.';
    } else {
      const done = stmtRows ? completedRows(stmtRows, failure.completed, unmatched) : new Set<number>();
      if (done.size) this.clearCoveredDrafts(done);
      written =
        `${plural(failure.completed, 'statement')} before it ran` +
        (done.size ? `; ${plural(done.size, 'draft')} cleared.` : '.') +
        (unmatched.length ? ` ${plural(unmatched.length, 'statement')} did not match a row.` : '') +
        ' The remaining drafts are still pending.';
    }
    this.reviewError = `${failure.message}${where}\n${written}`;
    toasts.error(atomic || failure.completed === 0 ? 'Nothing was written' : 'The write stopped partway', written);
  }
  /** Row statements that matched NO row (deleted, key changed) — not "Applied":
   *  keep those drafts and the modal, clear only the rows fully written. */
  private reportUnmatched(unmatched: readonly number[], texts: readonly string[], ranSql: string): void {
    const stmtRows = this.reviewStmtRows?.sql === ranSql ? this.reviewStmtRows.rows : null;
    const { written, message } = unmatchedReport(unmatched, stmtRows, this.engine === 'mongodb' ? texts.map(mongoStatementId) : []);
    if (written?.size) this.clearCoveredDrafts(written);
    this.reviewError = message;
    toasts.error('Did not match any row', message);
  }

  async runReview(): Promise<void> {
    if (!this.reviewSql || !this.connectionId || this.runningReview) return;
    const expectedConn = this.reviewSql.target?.connId ?? this.connectionId;
    if (expectedConn && database.selectedConnId !== expectedConn) {
      this.reviewError = 'Active connection changed — switch back to run against the original target.';
      return;
    }
    if (database.tab?.ranCurrent?.() === false || this.reviewSql.stale || this.connectionId !== expectedConn || this.reviewSql.target?.scope !== this.scopeNode())
      return void (this.reviewError = 'The database or result changed. Reopen the review from the original result.');
    const sql = this.reviewSql.sql.trim();
    if (this.engine === 'redis' && !sql.split('\n').some(s => s.trim() && !s.trimStart().startsWith('#')))
      return void (this.reviewError = 'There are no Redis commands to run. Check the skipped changes.');
    if (!sql) return;
    this.runningReview = true;
    const tabId = database.tab?.id, result = this.result, statement = this.statement, engine = this.engine;
    const connId = database.selectedConnId;
    try {
      const scope = this.scopeNode();
      const batch = reviewBatchSql(this.engine, sql);
      this.reviewError = null;
      const res = await database.runManagedStatement(batch.sql, scope);
      if ('canceled' in res) {
        if (res.canceled === 'declined') toasts.info('Write canceled');
        return;
      }
      const failure = batchFailure(res, batch.atomic);
      const miss = affectedCheck(engine, res, batch.atomic, sql);
      if (failure) return this.reportPartialReview(failure, batch.atomic, sql, miss?.unmatched);
      if (miss?.unmatched.length) return this.reportUnmatched(miss.unmatched, miss.unmatchedStmts, sql);
      toasts.success('Applied', 'Statement ran successfully');
      if (connId) {
        database.conn?.touchActivity?.(connId);
        if (/^\s*(?:CREATE|ALTER|DROP|RENAME|TRUNCATE)\b/i.test(sql)) database.objects?.invalidateCache?.(connId);
      }
      if (miss?.multi.length) toasts.warn('An edit changed more than one row', `${plural(miss.multi.length, 'UPDATE')} matched several rows — the key may not be unique.`);
      const rec = reconcileReviewDrafts(engine, this.reviewStmtRows?.sql, this.reviewStmtRows?.rows, sql, this.reviewCovers?.keys());
      const clear = () => this.clearCoveredDrafts(rec.appliedRows ?? undefined, true);
      if (rec.keptRows > 0) {
        toasts.info('Kept un-applied edits', `${plural(rec.keptRows, 'edited row')} stayed pending because the statement changed or was skipped.`);
      }
      this.reviewSql = null;
      // Flat Redis results have no primary key to carry skipped drafts through a refresh.
      if (engine === 'redis' && rec.keptRows) return clear();
      if (database.tab?.id !== tabId || database.selectedConnId !== connId ||
          database.tab?.ranCurrent?.() === false || result !== this.result || scope !== this.scopeNode() || statement !== this.statement) {
        clear();
        toasts.info('Applied in another tab', 'Re-run that tab to see the change.');
        return;
      }
      // C-292: the written drafts stay on screen until the re-query's rows replace them (no flash of
      // the old value); the carry to the new result leaves them out, and they are cleared after it.
      this.applied = new Set([...(this.reviewCovers ?? [])].filter(([r]) => !rec.appliedRows || rec.appliedRows.has(r)).map(([, p]) => p));
      try {
        await database.runQuery(this.statement ?? undefined, scope, { transient: true, keepOffset: true, maxRows: result?.auto_limited ?? undefined });
      } finally {
        this.applied = null;
        clear();
      }
    } catch (e) {
      toastError('Couldn’t run the statement', e);
      // keep the modal open so the user can fix the SQL and retry
    } finally {
      this.runningReview = false;
    }
  }

  // ── Row selection & delete (review-gated) ──────────────────────────────────
  // Selection uses liveRows indices. Each selection change or result reset
  // replaces the set, invalidating any pending hidden-row confirmation.
  selected: Set<number> = $state(new Set());
  lastClickedIdx: number | null = $state(null);

  /** Clear the selection whenever the upstream result changes (incl. the
   *  re-query after a delete runs). Pending cell drafts are keyed by liveRows
   *  index, so a result change invalidates them too — cleared together. */
  resetForResult(): void {
    this.clearSelection();
    [this.pending, this.undoStack, this.redoStack] = [new Map(), [], []];
    this.cancelEdit();
    // Keep drafts available to copy, but never rebind a modal to a replacement row.
    untrack(() => {
      if (this.docEditor) this.docEditor.stale = true;
      if (this.reviewSql) this.reviewSql.stale = true;
      if (this.viewer?.edit) {
        this.viewer.edit = null;
        this.viewerErr = 'The result changed. Copy your changes and reopen the cell.';
      }
    });
  }

  readonly allInViewSelected: boolean = $derived(
    this.viewOrder.length > 0 && this.viewOrder.every((i) => this.selected.has(i)),
  );

  toggleRow(idx: number, e: MouseEvent): void {
    e.stopPropagation();
    if (this.filterStale) return;
    const next = new Set(this.selected);
    if (e.shiftKey && this.lastClickedIdx !== null) {
      // Range over the CURRENT visible order, so it stays intuitive with a sort
      // or filter active.
      const order = this.viewOrder;
      const a = order.indexOf(this.lastClickedIdx);
      const b = order.indexOf(idx);
      if (a !== -1 && b !== -1) {
        const [lo, hi] = a < b ? [a, b] : [b, a];
        for (let k = lo; k <= hi; k++) next.add(order[k]);
        this.selected = next;
        this.lastClickedIdx = idx;
        return;
      }
    }
    if (next.has(idx)) next.delete(idx);
    else next.add(idx);
    this.selected = next;
    this.lastClickedIdx = idx;
  }

  toggleAllInView(): void {
    if (this.filterStale) return;
    const next = new Set(this.selected);
    if (this.allInViewSelected) this.viewOrder.forEach((i) => next.delete(i));
    else this.viewOrder.forEach((i) => next.add(i));
    this.selected = next;
  }

  clearSelection(): void {
    this.selected = new Set();
    this.lastClickedIdx = null;
  }

  /** Build a DELETE / deleteMany targeting the given rows (by liveRows index). */
  private buildDelete(indices: number[]): { title: string; sql: string } | null {
    if (!this.result || !this.editable || indices.length === 0) return null;
    const ctx = this.editCtx();
    if (!ctx) return null;
    return adapterFor(this.engine).buildDelete(indices, ctx);
  }

  deleteRows(indices: number[]): void {
    if (!this.result || !this.editable || indices.length === 0) return;
    const built = this.buildDelete(indices);
    // Undo of a DELETE = INSERT of the rows — only when the statement loaded every column (`SELECT *`).
    const undo = built && this.engine !== 'mongodb' && /^\s*select\s+\*\s+from\b/i.test(this.statement ?? '') ? adapterFor(this.engine).buildInsert(indices, this.editCtx()!) : null;
    if (built) this.openReview(built.title, built.sql, undefined, null, null, undo);
    else toasts.info('Row deletion unavailable', 'These rows cannot be deleted safely from the results editor. You can still edit values.');
  }
  deleteSelected(): void {
    // Toolbar, context menu and keyboard must all warn about hidden selections.
    if (this.filterStale) return;
    const { selected, viewOrder, liveRows } = this;
    const visibleSet = viewOrder.length < liveRows.length ? new Set(viewOrder) : undefined;
    void resolveDeleteTargets(selected, liveRows.length, visibleSet).then((rows) => {
      if (rows?.length && selected === this.selected && viewOrder === this.viewOrder && !this.filterStale) this.deleteRows(rows);
    });
  }

  // ── Generate SQL from selected rows (0003b) ────────────────────────────────
  // For an editable single-table result, turn the selection into reusable SQL
  // using the same escaping as inline edits/deletes (`valueLiteral`). One opens a
  // new tab (INSERTs); the other copies a `pk IN (…)` predicate to the clipboard.

  /** Selected liveRows indices, in the current visible order, bounds-checked. */
  selectedIndices(): number[] {
    return this.filterStale ? [] : this.viewOrder.filter((i) => this.selected.has(i) && i >= 0 && i < this.liveRows.length);
  }

  /** Open the given rows as insert statements in a new tab — NOT run. */
  copyRowsAsInsert(idxs: number[], options?: { omitNulls?: boolean }): void {
    const target = this.copyTarget;
    if (!target || !this.result || idxs.length === 0) return;
    const text = adapterFor(this.engine).buildInsert(
      idxs,
      this.ctx({ db: target.db, table: target.table, pkCols: this.editPkCols }),
      options,
    );
    if (!text) return;
    void database.openInNewTab(text, {
      name: `INSERT ${target.table}`,
      node: this.scopeNode() ?? undefined,
    });
    const n = idxs.length;
    toasts.success(
      'Generated',
      this.engine === 'mongodb'
        ? `insertMany with ${plural(n, 'document')}`
        : `${n} INSERT statement${n === 1 ? '' : 's'}`,
    );
  }

  /** Build a `pk IN (…)` (single-PK) or OR-of-ANDs (composite) predicate for the
   *  selected rows and copy it to the clipboard. */
  copySelectedWhere(): void {
    if (!this.editable || this.editPkCols.length === 0) return;
    const idxs = this.selectedIndices();
    if (idxs.length === 0) return;
    const ctx = this.editCtx();
    if (!ctx) return;
    let where: string;
    if (this.editPkCols.length === 1) {
      const pk = this.editPkCols[0];
      const ci = this.result!.columns.findIndex((c) => c.name === pk);
      const typeHint = this.result!.columns[ci]?.type_hint;
      const list = idxs.map((i) => valueLiteral(this.engine, this.liveRows[i][ci], typeHint)).join(', ');
      where = `${ctx.qid(pk)} IN (${list})`;
    } else {
      where = idxs.map((i) => `(${whereByPk(ctx, i)})`).join(' OR ');
    }
    // copyWithToast reports a failed copy itself; "Copied" only when it landed.
    void copyWithToast(where, ['Copied', `WHERE for ${plural(idxs.length, 'row')}`]);
  }

  // ── Cell viewer ────────────────────────────────────────────────────────────
  viewer: CellView | null = $state(null);
  viewerJson = $state(false);
  viewerEditing: boolean = $state(false);
  viewerDraft: string = $state('');
  private viewerSeed = '';
  viewerErr: string | null = $state(null);
  readonly viewerText: string = $derived(
    this.viewer?.formatted && this.viewer.sql ? formatSql(this.viewer.raw) : (this.viewer?.raw ?? ''),
  );

  openCell(v: unknown, rowIdx = -1, colIdx = -1): void {
    const col = colIdx >= 0 ? this.result?.columns[colIdx] : undefined;
    const parked = col?.binary ? this.pendingValue(rowIdx, colIdx) : undefined;
    const raw = parked === undefined ? v : blobBase64(parked === SET_EMPTY ? '' : parked);
    const blob = col?.binary && !this.result?.masked ? blobForViewer(col, raw) : null;
    const edit = rowIdx >= 0 && colIdx >= 0 && !this.reviewSql && this.canEditColumn(colIdx, !!blob) ? { rowIdx, colIdx } : null;
    const meta = {
      rowIdx: rowIdx >= 0 ? rowIdx : undefined,
      colIdx: colIdx >= 0 ? colIdx : undefined,
      colName: col?.name,
      typeHint: col?.type_hint ?? null,
      isNull: v === null || v === undefined,
      originalValue: v,
    };
    this.viewerEditing = false;
    this.viewerErr = null;
    if (typeof raw === 'string' && col?.binary) {
      this.viewer = { raw, sql: false, formatted: false, edit, binary: true, blob, ...meta };
    } else if (typeof v === 'string') {
      this.viewer = { raw: v, sql: looksLikeSql(v), formatted: looksLikeSql(v), edit, ...meta };
    } else if (v === null || v === undefined) {
      this.viewer = { raw: 'NULL', sql: false, formatted: false, edit, ...meta };
    } else {
      this.viewer = { raw: prettyJson(v), sql: false, formatted: false, edit, ...meta };
    }
  }

  startViewerEdit(draft?: string): void {
    if (!this.viewer?.edit) return;
    const prev = this.liveRows[this.viewer.edit.rowIdx]?.[this.viewer.edit.colIdx];
    this.viewerJson = !!this.viewer.blob?.json;
    this.viewerDraft = this.viewerSeed = this.viewer.blob?.source ??
      draft ?? (prev === null || prev === undefined ? '' : isComplex(prev) ? prettyJson(prev) : cellStr(prev));
    this.viewerErr = null;
    this.viewerEditing = true;
  }

  /** Leaving the viewer (Esc, close): a changed draft is parked as a pending change, not thrown away (C-277). */
  closeViewer(): void {
    if (this.viewerEditing && this.viewer?.edit && this.viewerDraft !== this.viewerSeed) return this.saveViewerEdit();
    [this.viewer, this.viewerEditing] = [null, false];
  }
  /** Validate + hand the viewer draft to the normal cell-edit review flow
   *  (commitEdit builds the engine-correct UPDATE / updateOne). */
  saveViewerEdit(): void {
    if (!this.viewer?.edit) return;
    const { rowIdx, colIdx } = this.viewer.edit;
    const prev = this.liveRows[rowIdx]?.[colIdx];
    let value = this.viewerDraft;
    if (this.viewer.blob) {
      if (this.reviewSql || !this.canEditColumn(colIdx, true) || prev !== this.viewer.originalValue || typeof prev !== 'string')
        return void (this.viewerErr = 'This cell changed or is now read-only. Reopen it to continue.');
      value = restoreBlobDraft(this.viewerSeed, value);
      this.viewerErr = blobDraftError(value, this.viewerJson, this.viewer.typeHint);
      if (this.viewerErr) return;
      if (value !== this.viewerSeed) this.withRow(rowIdx, p => {
        if (blobBase64(value) === prev) p.cells.delete(colIdx);
        else p.cells.set(colIdx, value || SET_EMPTY);
      });
      this.viewer = null;
      this.viewerEditing = false;
      return;
    }
    if (isComplex(prev) && this.viewerDraft.trim() !== '') {
      const parsed = safeJsonParseResult<unknown>(this.viewerDraft);
      if (!parsed.ok) {
        this.viewerErr = `Invalid JSON: ${loadErrorText(parsed.error)}`;
        return;
      }
      // Canonicalize to compact JSON so the no-change check and the
      // generated statement both work off the same form.
      value = compactJson(parsed.value);
    }
    this.viewer = null;
    this.viewerEditing = false;
    this.editing = { rowIdx, colIdx, value };
    this.commitEdit();
  }

  // ── Whole-document editor (JSON / Vertical views) ──────────────────────────
  // The full row as one JSON object; Save builds a Mongo updateOne / per-column
  // SQL UPDATE for review. `rowIdx === -1` is the INSERT editor (insertOne / INSERT).
  docEditor: { rowIdx: number; draft: string; err: string | null; stale?: boolean } | null = $state(null);

  openDocEditor(rowIdx: number): void {
    if (!this.result || (rowIdx < 0 ? !this.insert.target : !this.editable)) return;
    const o: Record<string, unknown> = rowIdx < 0 ? Object.create(null) : this.rowObject(rowIdx);
    // Template of the shown columns; a single key / Mongo `_id` regenerates.
    const omit = new Set(this.engine === 'mongodb' ? ['_id'] : this.editPkCols.length === 1 ? this.editPkCols : []);
    if (rowIdx < 0) for (const c of this.result.columns) if (!omit.has(c.name)) o[c.name] = null;
    this.docEditor = { rowIdx, draft: prettyJson(o), err: null };
  }

  /** Row `rowIdx` as one `{ column: value }` object — the whole document the
   *  editor and the raw viewer show (Mongo values stay Extended JSON). */
  rowObject(rowIdx: number): Record<string, unknown> {
    const o: Record<string, unknown> = Object.create(null);
    this.result?.columns.forEach((c, i) => (o[c.name] = this.liveRows[rowIdx]?.[i]));
    return o;
  }

  // ── Raw document viewer (read-only, searchable) ────────────────────────────
  // The complete row pretty-printed as JSON in a read-only editor — the whole
  // document as text, not the collapsed tree, so ⌘F reaches every nested value.
  // `text` is serialized once on open (never per render).
  rawDoc: { rowIdx: number; text: string } | null = $state.raw(null);
  /** Menu label: Mongo rows ARE documents; any other engine's row is a JSON view. */
  get rawDocLabel(): string { return this.engine === 'mongodb' ? 'View full document' : 'View raw JSON'; }
  /** The result's connection `timezone` parameter: the zone date-time columns are shown in (temporal-zone.ts). */
  get sessionTz(): unknown { return database.connections.find((c) => c.id === this.connectionId)?.params?.timezone; }

  openRawDoc(rowIdx: number): void {
    if (!this.result || rowIdx < 0 || !this.liveRows[rowIdx]) return;
    this.rawDoc = { rowIdx, text: prettyJson(this.rowObject(rowIdx)) };
  }

  saveDocEdit(): void {
    if (!this.docEditor || !this.result) return;
    if (this.docEditor.stale) return void (this.docEditor.err = 'The result changed. Copy your changes and reopen the document.');
    const { rowIdx } = this.docEditor;
    const ins = this.insert.target;
    const res = safeJsonParseResult<unknown>(this.docEditor.draft);
    if (!res.ok) {
      this.docEditor.err = `Invalid JSON: ${loadErrorText(res.error)}`;
      return;
    }
    const parsed = res.value;
    if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
      this.docEditor.err = 'Document must be a JSON object';
      return;
    }
    const doc = parsed as Record<string, unknown>;
    const ctx = rowIdx < 0 ? ins && this.ctx({ ...ins, pkCols: [] }) : this.editCtx();
    if (!ctx) return;
    if (rowIdx < 0) {
      const sql = adapterFor(this.engine).buildInsertDoc?.(doc, ctx) ?? null;
      if (!sql) {
        this.docEditor.err = 'No field matches a column of this table';
        return;
      }
      this.docEditor = null;
      const diff: DiffLine[] = [...flattenPaths(doc)].map(([path, v]) => ({
        row: -1,
        path,
        op: 'set',
        before: '∅',
        after: v === null || v === undefined ? 'null' : cellStr(v),
      }));
      this.openReview(this.engine === 'mongodb' ? 'Review insertOne' : 'Review INSERT', sql, diff);
      return;
    }
    const built = adapterFor(this.engine).buildReplace?.(rowIdx, doc, ctx) ?? null;
    if (!built && compactJson(doc) !== compactJson(this.rowObject(rowIdx))) return void (this.docEditor.err = 'Nothing to save: only read-only fields changed (key columns, or field names with "." or "$").');
    this.docEditor = null;
    if (built) this.openReview(built.title, built.sql, built.diff);
  }
}
