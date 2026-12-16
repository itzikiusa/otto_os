import type { DbEngine } from '../../lib/api/types';
import { codeStatements } from '../../lib/database/sql-util.ts';
import { splitModeFor } from '../../lib/database/sql-dialect.ts';

export interface ReviewTargetInfo {
  connId: string | null;
  connName: string;
  environment?: string | null;
  readOnly?: boolean;
  scope: string | null;
}

export interface ReconcileResult {
  /** null means every covered row matched/unmodified (clear all reviewCovers). */
  appliedRows: ReadonlySet<number> | null;
  /** Number of covered rows kept because their generated statements were edited or removed. */
  keptRows: number;
}

function normalizeStmt(sql: string): string {
  // Whitespace inside literals is data. Keep formatting-only edits conservatively.
  return sql.trim().replace(/;+\s*$/, '');
}

/**
 * Compare the original generated batch (`originalSql`, with parallel `stmtRows`)
 * against the text the user actually executed in ReviewModal (`ranSql`).
 * Only rows whose generated statement(s) remained intact in `ranSql` count as
 * applied; edited or deleted statements preserve their cell drafts.
 */
export function reconcileReviewDrafts(
  engine: DbEngine | null,
  originalSql: string | null | undefined,
  stmtRows: readonly number[] | null | undefined,
  ranSql: string,
  coveredRows?: Iterable<number>,
): ReconcileResult {
  if (!originalSql || !stmtRows) {
    return { appliedRows: null, keptRows: 0 };
  }
  const redis = engine === 'redis';
  // A skipped Redis row is a comment with no corresponding statement.
  const skipped = new Set(coveredRows);
  for (const row of stmtRows) skipped.delete(row);
  if (originalSql.trim() === ranSql.trim()) {
    if (skipped.size) return { appliedRows: new Set(stmtRows), keptRows: skipped.size };
    return { appliedRows: null, keptRows: 0 };
  }

  const mode = splitModeFor(engine);
  const statements = (sql: string) => redis
    ? sql.split('\n').map((line) => line.trim()).filter((line) => line && !line.startsWith('#'))
    : codeStatements(sql, mode).map((s) => normalizeStmt(s.text));
  const origStmts = statements(originalSql);
  if (origStmts.length !== stmtRows.length) {
    // Unknown mapping (e.g. wrapper/comments changed statement split): keep drafts safely.
    const uniqueRows = new Set(stmtRows);
    return { appliedRows: new Set<number>(), keptRows: uniqueRows.size + skipped.size };
  }

  const ranCounts = new Map<string, number>();
  for (const norm of statements(ranSql)) {
    if (!norm) continue;
    ranCounts.set(norm, (ranCounts.get(norm) ?? 0) + 1);
  }

  const rowToStmts = new Map<number, string[]>();
  for (let i = 0; i < stmtRows.length; i++) {
    const r = stmtRows[i];
    const list = rowToStmts.get(r);
    if (list) list.push(origStmts[i]);
    else rowToStmts.set(r, [origStmts[i]]);
  }

  const appliedRows = new Set<number>();
  let keptRows = skipped.size;
  for (const [row, needed] of rowToStmts) {
    let ok = true;
    const temp = new Map<string, number>();
    for (const st of needed) {
      const used = (temp.get(st) ?? 0) + 1;
      if ((ranCounts.get(st) ?? 0) < used) {
        ok = false;
        break;
      }
      temp.set(st, used);
    }
    if (ok) {
      for (const [st, used] of temp) ranCounts.set(st, (ranCounts.get(st) ?? 0) - used);
      appliedRows.add(row);
    } else {
      keptRows += 1;
    }
  }
  return { appliedRows, keptRows };
}
