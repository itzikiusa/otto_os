// Database Explorer store — query runs: run (with the guarded-write
// confirmation), paging, managed statements, Explain / query plans, cancel
// (client abort + server-side cancel), re-attaching to a run whose HTTP wait was
// lost, and the per-tab result memory budget. The DatabaseStore façade owns one
// instance as `runs` and delegates its public methods here.

import { api, ApiError } from '../../api/client';
import { executionTarget } from '../../database/connectionTarget';
import { connectionList } from '../connectionList.svelte';
import { confirmer } from '../../confirm.svelte';
import type {
  Connection,
  DbQueryPlan,
  DbQueryStatus,
  Id,
  QueryResult,
  RunQueryReq,
} from '../../api/types';
import { toasts } from '../../toast.svelte';
import { router } from '../../router.svelte';
import { parkedEditCount, releaseGridResult } from '../../database/grid-tab-state';
import { boundPage, priorPage, estimateResultBytes, evictGridCacheNow, isReleased, releasedStub, resultBudget } from '../db-result-budget';
import { loadErrorText } from '../../loadError';
import { sendQueryCancel } from './queryCancel';
import { isReadOnlyRefusal, isWriteBlocked, newQueryId, rawResult } from './model';
import type {
  GuardedWriteAnswer,
  ManagedWriteCanceled,
  PendingRun,
  QueryTab,
  QueryRunOptions,
} from './model';
import { parseExplicitLimit } from './statement';
import { countStatements, isDdl, isSingleRead } from '../../database/sql-util';
import { splitModeFor } from '../../database/sql-dialect';
import type { DatabaseStore } from '../database.svelte';

// Redis KEYS has a separate approval for blocking the server during a read.
// A profile-level write refusal never offers an override, even to an agent.
function blockingRedisRead(e: unknown): boolean {
  return e instanceof ApiError && /^(write_blocked|read_only): KEYS blocks/.test(e.message);
}

/** The DatabaseStore members this part reads and calls (its whole contract with the façade). */
export type QueryRunsHost = Pick<
  DatabaseStore,
  | 'accessEpoch'
  | 'activeDb'
  | 'livePendingEdits'
  | 'activePane'
  | 'activeTab'
  | 'capabilities'
  | 'conn'
  | 'connBase'
  | 'epochs'
  | 'loadHistory'
  | 'locateTab'
  | 'persist'
  | 'planOpen'
  | 'queryPlan'
  | 'refreshSchema'
  | 'rowLimit'
  | 'selectedConn'
  | 'selectedConnId'
  | 'sideTab'
  | 'tab'
  | 'tabByUid'
  | 'tabs'
>;

export class DbQueryRunsStore {
  private readonly db: QueryRunsHost;
  constructor(db: QueryRunsHost) {
    this.db = db;
  }

  private planSeq = 0;
  planTabUid: string | null = $state(null); // Show the plan only beside its own tab.

  /**
   * In-flight runs, keyed by tab id. Non-reactive (plain Map): lets us cancel a
   * running query (`abortQuery`) without storing a non-serializable controller
   * inside the reactive `$state` tab objects. Each entry carries the fetch
   * `AbortController` (to drop the HTTP wait), plus the `queryId` + `connId` the
   * run was issued with — so `abortQuery` can also tell the SERVER to cancel the
   * query engine-side (`POST …/db/cancel`), not just abandon the response.
   */
  runControllers = new Map<
    number,
    { controller: AbortController; queryId: string; connId: Id }
  >();
  /** Dedupe by run. A stopped poll may outlive its replacement on the same tab. */
  private reattaching = new Map<number, string>();

  // ── Result memory budget (lib/stores/db-result-budget.ts) ─────────────────
  /**
   * Land a result on a tab and account for it: every resident result across
   * the live tabs AND every parked connection snapshot shares one budget; past
   * it the least-recently-viewed results are released (rows dropped, columns
   * and stats kept) and the grid offers a Re-run.
   */
  private installResult(t: QueryTab, incoming: QueryResult): QueryResult {
    const offset = t.pending?.offset ?? 0;
    const result = boundPage(incoming, resultBudget.budget, offset, t.result, t.offset);
    t.ranCurrent = t.pending?.targetCurrent;
    t.offset = offset;
    t.result = rawResult(result);
    resultBudget.note(t.uid, estimateResultBytes(result));
    this.enforceResultBudget();
    return result;
  }

  /** Release least-recently-viewed results until the total fits the budget. */
  enforceResultBudget(): void {
    const pinned = new Set<string>();
    const shown = this.db.tabs[this.db.activeTab];
    if (shown) pinned.add(shown.uid);
    const consider = (tabs: QueryTab[]) => {
      for (const t of tabs) {
        // Never under a running query or un-applied cell edits.
        if (t.running || t.pending || parkedEditCount(t.uid) > 0) pinned.add(t.uid);
        // Refresh byte estimate to include any derived grid-view-cache built since install.
        if (t.result && !isReleased(t.result) && resultBudget.has(t.uid)) {
          resultBudget.resize(t.uid, estimateResultBytes(t.result));
        }
      }
    };
    consider(this.db.tabs);
    // The active connection also has a snapshot from when it was opened.
    // Its tab list can be stale and overlap the live list.
    for (const [id, snap] of this.db.conn.snapshots) {
      if (id !== this.db.selectedConnId) consider(snap.tabs);
    }
    if (shown) resultBudget.touch(shown.uid);
    for (const uid of resultBudget.pick(pinned)) {
      resultBudget.forget(uid);
      const t = this.db.tabByUid(uid);
      if (!t?.result || isReleased(t.result)) continue;
      evictGridCacheNow(t.result.rows);
      t.result = rawResult(releasedStub(t.result));
      releaseGridResult(uid);
    }
  }

  /**
   * Re-run the statement that produced the active tab's RELEASED result (same
   * statement, scope, offset and page size) — the grid's "Re-run" button.
   */
  rerunReleased(): Promise<QueryResult | null> {
    const t = this.db.tab;
    if (!t?.result || !isReleased(t.result) || !t.ran_statement) return Promise.resolve(null);
    // A batch or a write repeats its writes without a question: run it again from the editor (C-082).
    if (!isSingleRead(t.ran_statement, splitModeFor(this.db.selectedConn?.kind))) return Promise.resolve(null);
    return this.runQuery(t.ran_statement, t.ran_node, {
      keepOffset: true,
      transient: true,
      ...(t.result.auto_limited ? { maxRows: t.result.auto_limited } : {}),
    });
  }

  // ── Query ─────────────────────────────────────────────────────────────────

  /** True when `t` (a tab of connection `connId`) is the query tab on screen:
   *  the Database page is open, on that connection's DB workbench, with `t`
   *  as its active tab. */
  private isVisibleTab(connId: Id, t: QueryTab): boolean {
    return (
      (router.module === 'database' || router.module === 'connections') &&
      this.db.selectedConnId === connId &&
      this.db.activePane === null &&
      this.db.tab?.id === t.id
    );
  }

  /** Run the active tab's statement (or a given one) and store the result.
   *  `node` scopes it: omitted (`undefined`) → the active database; `null` →
   *  explicitly NO scope (how a result that ran unscoped is paged/refreshed —
   *  it must not pick up a database selected since). */
  async runQuery(
    statement?: string,
    node?: string | null,
    opts?: QueryRunOptions,
  ): Promise<QueryResult | null> {
    const id = this.db.selectedConnId;
    const origin = this.db.selectedConn ? { ...this.db.selectedConn } : null;
    const t = this.db.tab;
    const outcome = opts?.outcome;
    if (!id) {
      toasts.error('No connection selected');
      if (outcome) Object.assign(outcome, { status: 'invalid', error: 'no connection selected' });
      return null;
    }
    if ((opts?.keepOffset || opts?.pageOffset != null) && t.ranCurrent?.() === false) {
      const error = 'The connection settings changed. Run the query again before paging or refreshing.';
      toasts.info(error);
      if (outcome) Object.assign(outcome, { status: 'cancelled', error });
      return null;
    }
    const sql = (statement ?? t.statement).trim();
    if (!sql) {
      toasts.error('Statement is empty');
      if (outcome) Object.assign(outcome, { status: 'invalid', error: 'statement is empty' });
      return null;
    }
    // A transient run (the selected / current statement, variable-substituted)
    // must NOT clobber the editor's full multi-statement buffer.
    if (statement !== undefined && !opts?.transient) t.statement = statement;
    // The offset on the tab belongs to its displayed rows until a new result
    // arrives. A failed, cancelled or still-polling request cannot advance it.
    const offset = opts?.pageOffset ?? (opts?.keepOffset ? t.offset : 0);
    // Cancel any prior in-flight run for this tab before starting a new one
    // (server-side too, so a previous heavy query stops on the DB).
    this.planSeq++; // a late raw EXPLAIN must never supersede this run
    this.abortQuery(t.id);
    const controller = new AbortController();
    // Per-run id the server registers the query under; the same id lets the
    // cancel endpoint issue engine-native cancellation (KILL QUERY / etc.) and
    // the query-status endpoint re-attach to a run whose HTTP wait was lost.
    const queryId = newQueryId();
    const accessEpoch=this.db.accessEpoch;
    // The engine this run belongs to — a failure may land after the person has
    // switched connection, and its background toast must read it as THIS engine.
    const runEngine = this.db.capabilities?.engine ?? null;
    this.runControllers.set(t.id, { controller, queryId, connId: id });
    // Scope to the active database (so unqualified tables resolve) unless a
    // node was passed — `null` included, which means "no scope".
    const scopeNode = node === undefined ? this.db.activeDb || null : node;
    const destination = origin ? executionTarget(origin, scopeNode) : '';
    const settingsCurrent = origin && connectionList.captureRevision(origin);
    const activeDb = this.db.activeDb;
    const targetChanged = () => !settingsCurrent?.() || this.db.selectedConnId !== id || this.db.activeDb !== activeDb;
    t.running = true;
    t.error = null;
    t.err_statement = null;
    // Results live in global connection tabs across workspace switches. Bind
    // them to the profile at issue time, even if the host changes mid-query.
    const targetCurrent = origin ? connectionList.captureRevision(origin, 'global') : undefined;
    t.stopNotice = undefined;
    t.pending = { queryId, connId: id, sql, node: scopeNode, offset, targetCurrent, startedAt: Date.now() };
    this.db.persist.persistTabs();
    // Stop clears ownership immediately; its HTTP wait stays alive until the
    // native cancel responds, so the signal alone no longer identifies a live run.
    const stopped = () => accessEpoch !== this.db.accessEpoch || controller.signal.aborted
      || this.runControllers.get(t.id)?.controller !== controller || t.pending?.queryId !== queryId;
    try {
      // Honor an explicit LIMIT in the SQL; otherwise apply the configured
      // default row cap. The server also injects this LIMIT into the SQL so a
      // huge table isn't fully scanned — this value just sizes that cap.
      const maxRows = parseExplicitLimit(sql) ?? opts?.maxRows ?? this.db.rowLimit;
      const continueOnError = t.continue_on_error;
      // Per-tab timeout (opt-in; null / 0 = no limit).
      const tabTimeoutMs = t.timeout_ms ?? null;

      const tabMask = t.mask ?? false;
      // Dropped (below) once the human approves the write the read-only run
      // refused — the re-run is then an ordinary run under their own confirm.
      let readOnly = opts?.readOnly === true || opts?.strictReadOnly === true;
      const post = (confirmWrite: boolean): Promise<QueryResult> => {
        const body: RunQueryReq = {
          statement: sql,
          max_rows: maxRows,
          node: scopeNode,
          confirm_write: confirmWrite,
          // Per-run id so the cancel endpoint can issue engine-native
          // cancellation (KILL QUERY / etc.) for this in-flight query.
          query_id: queryId,
          // Footer pager: server appends OFFSET (Mongo: skip) when auto-limiting.
          ...(offset > 0 ? { offset } : {}),
          // Keyset "Next" (Mongo): the previous page's `next_cursor`, echoed back
          // so the server pages by `_id > cursor` instead of `skip`. Sent next to
          // `offset` — the server ignores `skip` when the cursor applies and falls
          // back to it when the find isn't keyset-eligible.
          ...(opts?.cursor !== undefined ? { cursor: opts.cursor } : {}),
          // Driver-enforced timeout (engine-native, e.g. MySQL MAX_EXECUTION_TIME).
          ...(tabTimeoutMs && tabTimeoutMs > 0 ? { timeout_ms: tabTimeoutMs } : {}),
          // Server-side PII/prod masking: redacts cell values before they leave
          // the server. Only sent when the toggle is explicitly on.
          ...(tabMask ? { mask: true } : {}),
          ...(continueOnError ? { continue_on_error: true } : {}),
          ...(readOnly ? { read_only: true } : {}),
          ...(opts?.explain ? { explain: true } : {}),
        };
        return api.post<QueryResult>(`${this.db.connBase(id)}/query`, body, controller.signal);
      };

      let result: QueryResult;
      try {
        result = await post(false);
      } catch (e) {
        if (stopped() || opts?.strictReadOnly) throw e;
        if (origin?.read_only && !(origin.kind === 'redis' && blockingRedisRead(e))) throw e;
        if (readOnly && isReadOnlyRefusal(e)) {
          // An agent's read-only run hit a write/DDL: the human decides. A
          // guarded connection always takes the typed confirm (and re-runs with
          // the explicit confirm flag); an unguarded one takes the caller's
          // attributed confirm, then re-runs as an ordinary run.
          const guarded = origin?.environment === 'prod' || origin?.read_only === true;
          opts?.awaitingHuman?.(guarded ? 'Waiting for the typed write confirm' : 'Waiting for you to allow the write');
          const answer: GuardedWriteAnswer = guarded
            ? await this.confirmGuardedWrite(origin, e, opts?.agentLabel, destination)
            : (await (opts?.confirmWrite?.() ?? Promise.resolve(false)))
              ? 'confirmed'
              : 'declined';
          if (answer !== 'confirmed' || stopped() || targetChanged()) {
            // A mistyped name was already explained by the gate.
            if (answer !== 'mismatch') toasts.info(targetChanged() ? 'Target changed. Run again to confirm.' : 'Write canceled');
            if (t.pending?.queryId === queryId) this.clearPending(t);
            if (outcome) Object.assign(outcome, { status: 'cancelled', error: targetChanged() ? 'the execution target changed' : 'the user declined the write' });
            return null;
          }
          readOnly = false;
          result = await post(guarded);
        } else if (isWriteBlocked(e)) {
          // A production write or blocking read can require explicit approval.
          opts?.awaitingHuman?.('Waiting for the typed write confirm');
          const answer = await this.confirmGuardedWrite(origin, e, opts?.agentLabel, destination);
          if (answer !== 'confirmed' || stopped() || targetChanged()) {
            if (answer !== 'mismatch') toasts.info(targetChanged() ? 'Target changed. Run again to confirm.' : 'Write canceled');
            if (t.pending?.queryId === queryId) this.clearPending(t);
            if (outcome) Object.assign(outcome, { status: 'cancelled', error: targetChanged() ? 'the execution target changed' : 'the user declined the write' });
            return null;
          }
          result = await post(true);
        } else {
          throw e;
        }
      }
      if (stopped()) {
        if (outcome) Object.assign(outcome, { status: 'aborted', error: 'the run was stopped or superseded' });
        return null;
      }
      this.db.conn.touchActivity?.(id);
      result = this.installResult(t, result);
      t.ran_statement = sql;
      t.ran_node = scopeNode;
      t.err_statement = null;
      this.clearPending(t);
      this.refreshHistory(id);
      // DDL run from here changed the schema: re-read the (cached) tree.
      if (isDdl(sql) && this.db.selectedConnId === id) void this.db.refreshSchema();
      if (outcome) outcome.status = 'ok';
      return result;
    } catch (e) {
      // A user-initiated abort isn't an error — leave the prior result intact.
      // What the Stop actually achieved is reported by `abortQuery` from the
      // server's cancel outcome — this only drops our wait, so it must not
      // claim the query stopped.
      if (stopped()) {
        if (outcome) Object.assign(outcome, { status: 'aborted', error: 'the query was stopped' });
        return null;
      }
      // The server answered → the query itself finished with an error.
      if (e instanceof ApiError) {
        if (outcome) Object.assign(outcome, { status: 'failed', error: loadErrorText(e) });
        this.clearPending(t);
        t.error = loadErrorText(e);
        // What failed — ErrorPanel's caret / "Ask AI to fix" describe THIS, not
        // the (possibly much larger, since edited) editor buffer.
        t.err_statement = sql;
        // The tab's inline ErrorPanel already says this when it's on screen —
        // only toast when the failing tab is NOT the one the person is looking at.
        // Headline only (the normalised title) — the full error, cause and
        // hint wait in the tab's ErrorPanel.
        if (!this.isVisibleTab(id, t)) {
          const msg = loadErrorText(e);
          void import('../../database/error-normalize').then((m) => toasts.error('Couldn’t query', m.normalizeDbError(runEngine, msg, sql).title));
        }
        return null;
      }
      // The HTTP wait was lost (page teardown / network blip) but the server
      // keeps executing the query detached — re-attach by query_id instead of
      // declaring failure.
      if (outcome) Object.assign(outcome, { status: 'detached', error: loadErrorText(e) });
      void this.reattach(t);
      return null;
    } finally {
      // Only clear running/controller if this run is still the current one
      // (a newer run may have replaced it).
      if (this.runControllers.get(t.id)?.controller === controller) {
        this.runControllers.delete(t.id);
        t.running = this.reattaching.get(t.id) === queryId && t.pending?.queryId === queryId;
      }
    }
  }

  /**
   * Page the active tab's auto-limited result by `delta` pages (±1, or a jump). The page
   * size is the server's applied LIMIT (`auto_limited`); re-runs the same
   * statement with the new row offset (server appends OFFSET / Mongo skip).
   * "Next" on a keyset-eligible Mongo find also echoes the page's `next_cursor`
   * back as `cursor`, so the server pages by `_id > cursor` instead of `skip`;
   * "Prev" stays offset-based. No-op when the current result wasn't auto-paginated.
   * The person's own pager asks first when this page holds un-applied edits (C-276).
   */
  async runPage(
    delta: number | { page: number },
    extra?: Pick<
      NonNullable<Parameters<DatabaseStore['runQuery']>[2]>,
      'readOnly' | 'confirmWrite' | 'agentLabel' | 'outcome' | 'awaitingHuman'
    >,
  ): Promise<QueryResult | null> {
    const t = this.db.tab;
    const pageSize = t?.result?.auto_limited ?? 0;
    // No known producing statement (a re-attached run from an older marker):
    // never fall back to re-running the whole editor buffer.
    if (!t || pageSize <= 0 || !t.ran_statement) return null;
    // A page the response-size budget cut short (C-190) continues at its first
    // unseen row, not one LIMIT further on: rows it dropped were never shown.
    const shown = t.result?.truncated_reason === 'bytes' ? t.result.rows.length : pageSize;
    // A typed page is absolute even if a byte cap left us between page boundaries.
    const next = typeof delta === 'number'
      ? delta === -1 ? priorPage(t.result) ?? Math.max(0, t.offset - pageSize)
        : Math.max(0, t.offset + (delta === 1 && shown > 0 ? shown : delta * pageSize))
      : (delta.page - 1) * pageSize;
    if (!Number.isSafeInteger(next) || next < 0 || next === t.offset) return null;
    const result = t.result;
    const edits = extra ? 0 : this.db.livePendingEdits;
    if (edits > 0 && !(await confirmer.ask(`${edits === 1 ? 'An un-applied change' : `${edits} un-applied changes`} on this page will be lost: the next page is a new result.`, { title: 'Discard changes?', confirmLabel: 'Discard', danger: true }))) return null;
    if (this.db.tab !== t || result !== t.result) return null; // the page changed while asking
    // The cursor belongs to the page the user is LEAVING — read it before the
    // re-run replaces `t.result`. It points at the very next page only.
    const cursor = delta === 1 ? (t.result?.next_cursor ?? undefined) : undefined;
    // Page the statement (and scope node) that PRODUCED the result — the editor
    // buffer / active DB may have been edited since the run. `ran_node` is
    // passed as-is: a `null` (ran unscoped) must stay unscoped, not fall back
    // to a database selected since. `transient` keeps the buffer untouched.
    return this.runQuery(t.ran_statement ?? undefined, t.ran_node, {
      ...extra,
      pageOffset: next,
      transient: true,
      cursor,
      // Keep the page size the pages are counted in: the result being paged
      // may have run with a different cap (an agent's `row_limit`, or a Limit
      // changed since) than the persisted default.
      maxRows: pageSize,
    });
  }

  /**
   * Typed confirmation for production writes and blocking Redis reads.
   * The user must type the connection name verbatim, so a write to
   * production is a deliberate, explicit act. `'confirmed'` only on an exact,
   * case-insensitive match. A typed name that doesn't match is explained here
   * (the shared prod-gate wording) and answers `'mismatch'`, so callers don't
   * add a second, vaguer "canceled" toast. Public so other write flows (the
   * import dialog keeps an import-worded copy today) can take the same gate.
   */
  async confirmGuardedWrite(
    conn: Pick<Connection, 'name' | 'environment'> & Partial<Pick<Connection, 'kind' | 'read_only'>> | null,
    blocked?: unknown,
    agentLabel?: string,
    destination = '',
  ): Promise<GuardedWriteAnswer> {
    if (!conn) return 'declined';
    const prod = conn.environment === 'prod';
    const label = prod ? 'PRODUCTION' : 'read-only';
    // An agent-driven write names who is asking — the typed confirm is the
    // person's decision about SOMEONE ELSE's statement.
    const who = agentLabel ? `${agentLabel} wants to run this. ` : '';
    // Redis `KEYS` is gated too — not a write, but it blocks the whole server
    // while it walks every key; say that instead of "can modify data".
    const blockingKeys = blockingRedisRead(blocked);
    if (conn.read_only && !(conn.kind === 'redis' && blockingKeys)) return 'declined';
    const body = blockingKeys
      ? `KEYS blocks the Redis server while it scans every key on the ${label} ` +
        `connection "${conn.name}" — prefer SCAN with MATCH/COUNT. Type the ` +
        `connection name to run it anyway.`
      : `You are about to run a WRITE / schema change on the ${label} connection ` +
        `"${conn.name}". This can modify or destroy data. Type the connection ` +
        `name to confirm.`;
    // Titled by what the connection IS — a read-only dev connection is not
    // "production". The danger Modal carries the tone; no glyph.
    const title = blockingKeys
      ? 'Confirm blocking command'
      : prod
        ? 'Confirm production write'
        : 'Confirm write on a read-only connection';
    const typed = await confirmer.promptText((destination ? destination + '\n\n' : '') + who + body, {
      title,
      confirmLabel: blockingKeys ? 'Run KEYS' : 'Run write',
      placeholder: conn.name,
      danger: true,
    });
    if (typed == null) return 'declined';
    if (typed.trim().toLowerCase() !== conn.name.trim().toLowerCase()) {
      toasts.info('Nothing was changed', 'What you typed didn’t match, so the action was canceled.');
      return 'mismatch';
    }
    return 'confirmed';
  }

  /**
   * Run an arbitrary statement against the selected connection (used by inline
   * cell edits / row deletes), applying the production / read-only write-gate:
   * if the server blocks the write, ask for a typed confirmation and retry with
   * the confirm flag. Returns the result, or `{ canceled }` saying why nothing
   * ran (see {@link ManagedWriteCanceled}).
   *
   * Throws on any non-guardrail failure so the caller keeps its own error UX.
   */
  async runManagedStatement(sql: string, node?: string | null): Promise<QueryResult | ManagedWriteCanceled> {
    const id = this.db.selectedConnId;
    const origin = this.db.selectedConn ? { ...this.db.selectedConn } : null;
    const accessEpoch = this.db.accessEpoch;
    const connEpoch = id ? this.db.epochs.of(id) : 0;
    if (!id) throw new Error('No connection selected');
    // Same scope rule as `runQuery`: only an OMITTED node means "active DB";
    // an explicit `null` (a grid edit of a result that ran unscoped) stays
    // unscoped instead of landing in whatever database is selected now.
    const scopeNode = node === undefined ? this.db.activeDb || null : node;
    const destination = origin ? executionTarget(origin, scopeNode) : '';
    const settingsCurrent = origin && connectionList.captureRevision(origin);
    const activeDb = this.db.activeDb;
    const targetChanged = () => !settingsCurrent?.() || this.db.selectedConnId !== id || this.db.activeDb !== activeDb;
    const post = (confirmWrite: boolean): Promise<QueryResult> =>
      api.post<QueryResult>(`${this.db.connBase(id)}/query`, {
        statement: sql,
        node: scopeNode,
        confirm_write: confirmWrite,
      });
    try {
      const res = await post(false);
      this.db.conn.touchActivity?.(id);
      return res;
    } catch (e) {
      if (isWriteBlocked(e) && (!origin?.read_only || (origin.kind === 'redis' && blockingRedisRead(e)))) {
        const answer = await this.confirmGuardedWrite(origin, e, undefined, destination);
        if (answer !== 'confirmed') return { canceled: answer };
        if (targetChanged() || accessEpoch !== this.db.accessEpoch || connEpoch !== this.db.epochs.of(id)) return { canceled: 'stale' };
        const res = await post(true);
        this.db.conn.touchActivity?.(id);
        return res;
      }
      throw e;
    }
  }

  /** The one statement Explain works on: `statement` (what Run would send —
   *  the selection, else the statement at the caret) or the tab's buffer.
   *  Null (with a toast) when it is empty or still holds several statements,
   *  so a trailing `DELETE` never rides along behind an `EXPLAIN`. */
  private explainTarget(statement?: string): string | null {
    const stmt = (statement ?? this.db.tab.statement).trim();
    if (!stmt) {
      toasts.error('Statement is empty');
      return null;
    }
    const mode = this.db.capabilities?.query_language === 'redis' ? 'line' : splitModeFor(this.db.selectedConn?.kind);
    if (countStatements(stmt, mode) > 1) {
      toasts.error('Explain one statement at a time', 'Put the cursor in it or select it.');
      return null;
    }
    return stmt;
  }

  /**
   * Run a real query plan for one statement as an ordinary tracked run (Stop
   * cancels it server-side): SQL engines prepend `EXPLAIN`, so the grid's
   * `ran_statement` names the plan; Mongo sends the `explain` flag. The plan
   * replaces the tab's result.
   */
  async runExplain(opts?: { readOnly?: boolean; statement?: string }): Promise<QueryResult | null> {
    const stmt = this.explainTarget(opts?.statement);
    if (stmt === null) return null;
    const run = { transient: true, readOnly: opts?.readOnly };
    return this.db.capabilities?.sql === true
      ? this.runQuery(`EXPLAIN ${stmt}`, undefined, run)
      : this.runQuery(stmt, undefined, { ...run, explain: true });
  }

  /**
   * Fetch a NORMALIZED query plan (`POST …/db/query-plan`) for the active
   * statement and open the plan panel. Falls back to the raw `EXPLAIN` → grid
   * path (`runExplain`) if the endpoint fails or can't normalize the plan, so
   * Explain always shows something. The statement is EXPLAIN-wrapped server-side
   * (never executed raw), so this is read-only even on a guarded connection.
   */
  async explainPlan(opts?: { readOnly?: boolean; statement?: string }): Promise<void> {
    const accessEpoch=this.db.accessEpoch;
    const id = this.db.selectedConnId;
    if (!id) {
      toasts.error('No connection selected');
      return;
    }
    const stmt = this.explainTarget(opts?.statement);
    if (stmt === null) return;
    const uid = this.db.tab?.uid ?? null;
    const seq = ++this.planSeq, node = this.db.activeDb;
    const currentProfile = this.db.selectedConn && connectionList.captureRevision(this.db.selectedConn);
    const current = () => seq === this.planSeq && accessEpoch === this.db.accessEpoch && currentProfile?.()
      && this.db.selectedConnId === id && this.db.activeDb === node && this.db.tab?.uid === uid;
    try {
      const plan = await api.post<DbQueryPlan>(`${this.db.connBase(id)}/query-plan`, {
        statement: stmt,
        node: node || null,
      });
      if (!current()) return;
      this.db.conn.touchActivity?.(id);
      this.db.queryPlan = plan;
      this.db.planOpen = true;
      this.planTabUid = uid;
    } catch {
      // Engine can't produce a normalized plan (or the endpoint failed) — fall
      // back to the always-available raw EXPLAIN → grid path.
      if (!current()) return;
      this.closePlan();
      await this.runExplain({ ...opts, statement: stmt });
    }
  }

  /** Close the query-plan panel and drop the plan. */
  closePlan(): void {
    this.planSeq++;
    this.db.planOpen = false;
    this.db.queryPlan = null;
  }

  /**
   * Stop the in-flight query for a tab (defaults to the active tab). Aborts the
   * fetch (drops our HTTP wait) AND tells the server to cancel the query
   * engine-side (`POST …/db/cancel` with the run's `query_id`) so the database
   * stops the heavy work and frees the cached connection — not just our client.
   * The server cancel never blocks stopping the UI. `report` (the user's Stop
   * button / Esc) toasts what the server says the Stop ACHIEVED — "stopped"
   * only when it really stopped; tab closes and superseded runs stay quiet.
   */
  abortQuery(tabId?: number, opts?: { report?: boolean }): void {
    const report = opts?.report === true;
    const id = tabId ?? this.db.tab?.id;
    if (id == null) return;
    const at = this.db.locateTab(id);
    if (at) {
      this.abortRunForTab(at.tab, report);
      // A captured tab ID can belong to a parked connection. Persist its
      // cleared marker there, so restoring/reloading cannot reattach the run.
      this.db.persist.persistTabsNow(at.connId);
      return;
    }
    // No retained tab (a closed/foreign run) — still drop the controller if held.
    const entry = this.runControllers.get(id);
    if (!entry) return;
    this.runControllers.delete(id);
    void sendQueryCancel(this.db.connBase(entry.connId), entry.queryId, report).finally(() => entry.controller.abort());
  }

  /**
   * Cancel one tab's run — server-side engine cancel (fire-and-forget), fetch
   * abort, and run-state reset. Works on snapshot tabs of a BACKGROUND
   * connection too, which is why it never persists: the localStorage key
   * belongs to the ACTIVE connection (callers that own it persist themselves).
   * The run's identity is the live controller entry, or — when the HTTP wait
   * was already lost and the tab is in re-attach mode — its pending marker.
   */
  abortRunForTab(t: QueryTab, report = false): void {
    const entry = this.runControllers.get(t.id);
    const target = entry ?? (t.pending ? { ...t.pending } : null);
    if (!target) return;
    this.runControllers.delete(t.id);
    // Governed queries are owned by their HTTP request. Aborting that request
    // first removes the native cancellation handle before /cancel can use it.
    // Capture this controller: a new run may start before cancellation settles.
    const queryId = target.queryId;
    if (report) t.stopNotice = { queryId, message: 'Stopped waiting. Checking whether the server stopped…' };
    void sendQueryCancel(this.db.connBase(target.connId), queryId, report, (message) => {
      if (t.stopNotice?.queryId === queryId) t.stopNotice = { queryId, message };
    }).finally(() => entry?.controller.abort());
    // The result on screen belongs to another statement than the one stopped:
    // drop it rather than show it under the new statement. A stopped page of
    // the same statement (the pager) keeps the page still on screen.
    if (t.result && t.pending && (t.pending.sql !== t.ran_statement || (t.pending.node ?? null) !== (t.ran_node ?? null))) {
      t.result = null;
      resultBudget.forget(t.uid);
    }
    // Clear UI ownership immediately; late results/errors cannot affect this
    // tab, and re-attach must not resurrect a run the user explicitly stopped.
    t.running = false;
    t.pending = null;
  }

  /** Forget a tab's pending run marker (persisted with the tabs). */
  private clearPending(t: QueryTab): void {
    if (!t.pending) return;
    const owner = t.pending.connId;
    t.pending = null;
    if (this.db.selectedConnId === owner) this.db.persist.persistTabs();
    else this.db.persist.persistTabsNow(owner);
  }

  /**
   * Re-attach a tab to a run whose HTTP wait was lost: poll the server's
   * `db/query-status` for the tab's `pending` run until it reports `done`
   * (install the parked result/error) or `unknown` (daemon restarted or the
   * outcome expired — stop quietly). The query itself keeps executing
   * server-side the whole time; this only recovers its outcome.
   */
  async reattach(t: QueryTab): Promise<void> {
    const pending = t.pending;
    if (!pending) return;
    if (this.reattaching.get(t.id) === pending.queryId) return;
    this.reattaching.set(t.id, pending.queryId);
    try {
      await this.reattachLoop(t, pending);
    } finally {
      if (this.reattaching.get(t.id) === pending.queryId) this.reattaching.delete(t.id);
    }
  }

  private async reattachLoop(
    t: QueryTab,
    pending: PendingRun,
  ): Promise<void> {
    t.running = true;
    let failures = 0;
    let lostSince = 0;
    const LOST = 'Lost contact with Otto while this query ran — retrying';
    // Re-entrancy / staleness guard: stop when the tab moved on to a different
    // run (a new runQuery replaces `pending`) or the marker was cleared.
    while (t.pending && t.pending.queryId === pending.queryId) {
      let st: DbQueryStatus;
      try {
        st = await api.post<DbQueryStatus>(`${this.db.connBase(pending.connId)}/query-status`, {
          query_id: pending.queryId,
        });
        if (t.pending?.queryId !== pending.queryId) return;
        failures = 0;
        if (t.error === LOST) t.error = null;
      } catch {
        // Daemon unreachable (laptop sleep, VPN, restart): back off (2 s → 30 s)
        // for as long as the marker stands — giving up left a dead spinner
        // over a query that may still run. After a minute, say so; Stop stays.
        lostSince ||= Date.now();
        if (Date.now() - lostSince >= 60_000 && t.pending?.queryId === pending.queryId) t.error = LOST;
        await new Promise((r) => setTimeout(r, Math.min(30_000, 2000 * 2 ** failures++)));
        continue;
      }
      lostSince = 0;
      if (st.status === 'running') {
        // A run this page didn't start (agent, other window, an old marker):
        // backfill its real start so the timer doesn't count from 0.
        if (
          st.elapsed_ms != null &&
          t.pending?.queryId === pending.queryId &&
          !t.pending.startedAt
        ) {
          t.pending = { ...t.pending, startedAt: Date.now() - st.elapsed_ms };
          this.db.persist.persistTabs();
        }
        await new Promise((r) => setTimeout(r, 1500));
        continue;
      }
      if (t.pending?.queryId !== pending.queryId) return; // superseded mid-poll
      if (st.status === 'done') {
        if (st.error != null) {
          t.error = st.error;
          t.err_statement = pending.sql ?? null;
        } else if (st.result) {
          this.db.conn.touchActivity?.(pending.connId);
          this.installResult(t, st.result);
          // The statement + scope the run was ISSUED with (kept in the marker).
          // Never the editor buffer: it is usually a multi-statement script the
          // run only took one statement of, and the pager re-runs ran_statement.
          t.ran_statement = pending.sql ?? null;
          t.ran_node = pending.node ?? null;
          t.error = null;
          t.err_statement = null;
        }
        this.refreshHistory(pending.connId);
      }
      // done or unknown: either way this run is over for the client.
      t.running = false;
      this.clearPending(t);
      return;
    }
    if (!t.pending && t.error === LOST) t.error = null;
  }

  private refreshHistory(id: Id): void {
    if (id === this.db.selectedConnId && this.db.sideTab === 'history') void this.db.loadHistory(id);
    else this.db.conn.markHistoryDirty(id);
  }

  /** Kick off re-attach polling for every tab restored with a pending run. */
  reattachPendingTabs(): void {
    for (const t of this.db.tabs) {
      if (t.pending && !this.runControllers.has(t.id)) void this.reattach(t);
    }
  }
}
