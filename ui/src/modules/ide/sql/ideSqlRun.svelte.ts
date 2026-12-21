import { safeJsonParse } from '../../../lib/safeJson.ts';
// Run a .sql file from the IDE editor against a saved connection (rc.7 should #8).
// The connection is chosen once per file and remembered on this device. A run goes
// through the DB Explorer's own query route and guards, unchanged: the Explorer's
// pre-run confirms (an open-ended transaction, destructive SQL on an unguarded
// connection), the daemon's refusal of any write on a Read-only connection, the
// typed confirmation it needs for a write on a Production one, and an approved
// reviewed change on an access-enforced connection. The result shows read-only in
// the SQL dock tab (no cell edits: those stay in the Explorer's reviewed path).

import { api, withDeadline, READ_DEADLINE_MS } from '../../../lib/api/client';
import { newId } from '../../../lib/id';
import type { Connection, DbCancelOutcome, QueryResult, RunQueryReq } from '../../../lib/api/types';
import { sqlStopNote, type SqlStopNote } from './ideSqlStop';
import { confirmer } from '../../../lib/confirm.svelte';
import { loadErrorText } from '../../../lib/loadError';
import { router } from '../../../lib/router.svelte';
import { lsGet, lsSet } from '../../../lib/storage';
import { database } from '../../../lib/stores/database.svelte';
import { isWriteBlocked } from '../../../lib/stores/database/model';
import { parseExplicitLimit } from '../../../lib/stores/database/statement';
import { confirmSqlRun } from '../../../lib/sqlResultsPort';
import { toasts } from '../../../lib/toast.svelte';
import { ide } from '../ideStore.svelte';

/** Engines that run a .sql file. */
const SQL_KINDS: readonly string[] = ['mysql', 'postgres', 'clickhouse'];
const LS_CONNS = 'otto_ide_sql_connections';

function remembered(): Record<string, string> {
  try {
    const raw = safeJsonParse<unknown>(lsGet(LS_CONNS), {});
    return raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as Record<string, string>) : {};
  } catch {
    return {};
  }
}

/** The connection id chosen for `path`, if any. */
export function sqlConnectionIdFor(path: string): string | null {
  return remembered()[path] ?? null;
}

class IdeSqlRun {
  /** The file the shown run came from. */
  path = $state('');
  conn = $state<Connection | null>(null);
  statement = $state('');
  result = $state.raw<QueryResult | null>(null);
  error = $state<string | null>(null);
  running = $state(false);
  startedAt = $state<number | null>(null);
  /** Stop was pressed and the engine-side cancel has not answered yet. */
  stopping = $state(false);
  /** What the cancel did — shown until the next run. */
  stopNote = $state<SqlStopNote | null>(null);
  private seq = 0;
  private inflight: { controller: AbortController; queryId: string; connId: string } | null = null;

  private async sqlConnections(): Promise<Connection[] | null> {
    if (!database.connections.length) await database.loadConnections();
    if (!database.connections.length && database.connectionsError) {
      toasts.error('Couldn’t load your database connections', database.connectionsError);
      return null;
    }
    return database.connections.filter((c) => SQL_KINDS.includes(c.kind));
  }

  /** Ask which connection runs `path` (and remember it); `null` when none was picked. */
  async chooseConnection(path: string): Promise<Connection | null> {
    const conns = await this.sqlConnections();
    if (!conns) return null;
    if (conns.length === 0) {
      toasts.push('error', 'No SQL connections', 'Add a MySQL, PostgreSQL or ClickHouse connection, then run the file again.', 6000, {
        action: { label: 'Open Connections', run: () => router.go('connections') },
      });
      return null;
    }
    const env = (c: Connection) => (c.environment === 'prod' ? ' · Production' : c.read_only ? ' · Read-only' : '');
    const picked = await confirmer.choose(`Statements from ${path.split('/').pop()} run on this connection from now on. Change it from the SQL tab.`, {
      title: 'Run this file on which connection?',
      options: conns.map((c) => ({ label: `${c.name}${env(c)}`, value: c.id, kind: 'normal' as const })),
    });
    const conn = conns.find((c) => c.id === picked.value) ?? null;
    if (!conn) return null;
    lsSet(LS_CONNS, JSON.stringify({ ...remembered(), [path]: conn.id }));
    if (this.path === path) this.conn = conn;
    return conn;
  }

  /** Run `sql` from `path` on the file's connection (asked for the first time). */
  async run(path: string, sql: string): Promise<void> {
    const statement = sql.trim();
    if (!statement) {
      toasts.error('Nothing to run', 'The statement is empty.');
      return;
    }
    const conns = await this.sqlConnections();
    if (!conns) return;
    const id = sqlConnectionIdFor(path);
    const conn = conns.find((c) => c.id === id) ?? (await this.chooseConnection(path));
    if (!conn || !(await confirmSqlRun(statement, conn))) return;
    this.supersede();
    const seq = ++this.seq;
    const controller = new AbortController();
    const queryId = `ide-sql-${newId()}`;
    this.inflight = { controller, queryId, connId: conn.id };
    Object.assign(this, { path, conn, statement, result: null, error: null, running: true, startedAt: Date.now(), stopping: false, stopNote: null });
    ide.openBottomTab('sql');
    const post = (confirmWrite: boolean) => {
      const body: RunQueryReq = {
        statement,
        max_rows: parseExplicitLimit(statement) ?? database.rowLimit,
        confirm_write: confirmWrite,
        query_id: queryId,
      };
      return api.post<QueryResult>(`/connections/${encodeURIComponent(conn.id)}/db/query`, body, controller.signal);
    };
    try {
      let result: QueryResult | null;
      try {
        result = await post(false);
      } catch (e) {
        if (!isWriteBlocked(e) || seq !== this.seq) throw e;
        // A guarded connection held the write: the Explorer's typed confirm decides.
        const answer = await database.runs.confirmGuardedWrite(conn, e);
        if (seq !== this.seq) return;
        if (answer !== 'confirmed') {
          if (answer !== 'mismatch') toasts.info('Write canceled');
          this.error = 'Not run: the write was not confirmed.';
          return;
        }
        result = await post(true);
      }
      if (seq === this.seq) this.result = result;
    } catch (e) {
      if (seq === this.seq && !controller.signal.aborted) this.error = loadErrorText(e);
    } finally {
      if (seq === this.seq) {
        this.running = false;
        this.inflight = null;
      }
    }
  }

  /** A new run replaces the one in flight: cancel it engine-side and drop its wait now
   *  (the new run's own result is what the dock shows next). */
  private supersede(): void {
    const run = this.inflight;
    if (!run) return;
    this.inflight = null;
    this.seq += 1;
    this.running = false;
    void api.post(`/connections/${encodeURIComponent(run.connId)}/db/cancel`, { query_id: run.queryId }).catch(() => {});
    run.controller.abort();
  }

  /** Stop the run in flight: ask the engine to cancel and show "Stopping…" until it
   *  answers; then say what happened (the statement may still be running). */
  async stop(): Promise<void> {
    const run = this.inflight;
    if (!run || this.stopping) return;
    this.stopping = true;
    this.stopNote = null;
    const deadline = withDeadline(READ_DEADLINE_MS);
    let note: SqlStopNote;
    try {
      const out = await api.post<DbCancelOutcome | undefined>(
        `/connections/${encodeURIComponent(run.connId)}/db/cancel`, { query_id: run.queryId }, deadline.signal,
      );
      note = sqlStopNote(out?.status);
    } catch (e) {
      note = sqlStopNote('failed', loadErrorText(e));
    } finally {
      deadline.done();
    }
    this.stopping = false;
    // The run already settled on its own (or a new one started): leave it alone.
    if (this.inflight !== run) { this.stopNote = note; return; }
    this.inflight = null;
    this.seq += 1;
    this.running = false;
    this.stopNote = note;
    run.controller.abort();
  }
}

export const ideSqlRun = new IdeSqlRun();
