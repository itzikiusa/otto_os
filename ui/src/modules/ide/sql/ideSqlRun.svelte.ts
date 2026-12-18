import { safeJsonParse } from '../../../lib/safeJson.ts';
// Run a .sql file from the IDE editor against a saved connection (rc.7 should #8).
// The connection is chosen once per file and remembered on this device. A run goes
// through the DB Explorer's own query route and guards, unchanged: the Explorer's
// pre-run confirms (an open-ended transaction, destructive SQL on an unguarded
// connection), the daemon's refusal of any write on a Read-only connection, the
// typed confirmation it needs for a write on a Production one, and an approved
// reviewed change on an access-enforced connection. The result shows read-only in
// the SQL dock tab (no cell edits: those stay in the Explorer's reviewed path).

import { api } from '../../../lib/api/client';
import { newId } from '../../../lib/id';
import type { Connection, QueryResult, RunQueryReq } from '../../../lib/api/types';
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
    this.stop();
    const seq = ++this.seq;
    const controller = new AbortController();
    const queryId = `ide-sql-${newId()}`;
    this.inflight = { controller, queryId, connId: conn.id };
    Object.assign(this, { path, conn, statement, result: null, error: null, running: true, startedAt: Date.now() });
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

  /** Stop the run in flight: the engine-side cancel, then drop the wait. */
  stop(): void {
    const run = this.inflight;
    if (!run) return;
    this.inflight = null;
    this.seq += 1;
    this.running = false;
    void api.post(`/connections/${encodeURIComponent(run.connId)}/db/cancel`, { query_id: run.queryId }).catch(() => {});
    run.controller.abort();
  }
}

export const ideSqlRun = new IdeSqlRun();
