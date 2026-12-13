// The query editor's run-time confirms, asked BEFORE the text is sent:
//  - a run that opens a transaction and leaves it open (MySQL / PostgreSQL):
//    its session is closed when the run ends, so the transaction is rolled
//    back — asked on every connection (`tx-shape.ts`);
//  - destructive SQL on connections the daemon does not guard. Guarded ones are
//    left to the daemon — Prod's typed confirmation (asking twice would teach
//    people to click through both), Read-only's outright refusal —
//    (`destructive-sql.ts`; the per-device preference in `runSafety`).
import { api } from '../../lib/api/client';
import type { Connection, QueryResult } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { loadErrorText } from '../../lib/loadError';
import { plural } from '../../lib/plural';
import { database } from '../../lib/stores/database.svelte';
import { runSafety } from '../../lib/stores/database/runSafety.svelte';
import { destructiveMessage, destructiveStatements, previewSelect } from './destructive-sql';
import { txShape, txUnclosedWarning } from './tx-shape';

/** True when `sql` may run on `conn` (the Explorer's selected connection unless
 *  another is named — an IDE .sql file's): nothing to warn about, or the person
 *  confirmed. With `connId`, one UPDATE / DELETE also offers "Count rows". */
export async function confirmRun(
  sql: string,
  conn: Pick<Connection, 'kind' | 'name' | 'environment' | 'read_only'> | null = database.selectedConn,
  connId?: string | null,
  target?: { label: string; activeDb: string | null; current: () => boolean; onChanged: () => void },
): Promise<boolean> {
  const kind = conn?.kind ?? null;
  const node = target ? target.activeDb : database.activeDb;
  const destination = target ? target.label + '\n\n' : '';
  if ((kind === 'mysql' || kind === 'postgres') && txShape(sql, kind)?.unclosed) {
    const ok = await confirmer.ask(destination + txUnclosedWarning(kind), {
      title: 'The transaction will be rolled back',
      confirmLabel: 'Run anyway',
      cancelLabel: 'Cancel',
      danger: false,
    });
    if (!ok) return false;
  }
  const guarded = conn?.environment === 'prod' || conn?.read_only === true;
  if (!runSafety.confirmDestructive || guarded) return true;
  const risky = destructiveStatements(sql, kind);
  if (risky.length === 0) return true;
  const message = destination + destructiveMessage(risky, conn?.name ?? 'this connection');
  const title = risky.length === 1 ? 'Run a destructive statement?' : 'Run destructive statements?';
  const ask = (m: string) => confirmer.ask(m, { title, confirmLabel: 'Run', cancelLabel: 'Cancel', danger: true });
  const preview = connId && risky.length === 1 ? previewSelect(risky[0].sql, kind) : null;
  if (!preview) return ask(message);
  const options = [{ label: 'Count rows', value: 'count' }, { label: 'Run', value: 'run', kind: 'danger' as const }];
  const pick = (await confirmer.choose(message, { title, options })).value;
  if (pick !== 'count') return pick === 'run';
  // Check again before sending even a read-only preview.
  if (target && !target.current()) { target.onChanged(); return false; }
  const count = await countRows(connId!, preview.count, node);
  if (target && !target.current()) { target.onChanged(); return false; }
  return ask(`${message}\n\n${count}`);
}

/** "It touches 1,204 rows right now." — the read-only COUNT of a preview. */
async function countRows(connId: string, sql: string, node: string | null): Promise<string> {
  try {
    const res = await api.post<QueryResult>(`${database.connBase(connId)}/query`, { statement: sql, node: node || null, read_only: true, max_rows: 1 });
    const n = Number(res.rows?.[0]?.[0]);
    return Number.isFinite(n) ? `It touches ${plural(n, 'row')} right now.` : 'Couldn’t read the row count.';
  } catch (e) {
    return `Couldn’t count the rows: ${loadErrorText(e)}`;
  }
}
