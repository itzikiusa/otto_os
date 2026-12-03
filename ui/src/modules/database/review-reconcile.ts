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
  return sql.trim().replace(/;+\s*$/, '').replace(/\s+/g, ' ');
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
): ReconcileResult {
  if (!originalSql || !stmtRows || stmtRows.length === 0) {
    return { appliedRows: null, keptRows: 0 };
  }
  if (normalizeStmt(originalSql) === normalizeStmt(ranSql)) {
    return { appliedRows: null, keptRows: 0 };
  }

  const mode = splitModeFor(engine);
  const origStmts = codeStatements(originalSql, mode).map((s) => normalizeStmt(s.text));
  if (origStmts.length !== stmtRows.length) {
    // Unknown mapping (e.g. wrapper/comments changed statement split): keep drafts safely.
    const uniqueRows = new Set(stmtRows);
    return { appliedRows: new Set<number>(), keptRows: uniqueRows.size };
  }

  const ranCounts = new Map<string, number>();
  for (const s of codeStatements(ranSql, mode)) {
    const norm = normalizeStmt(s.text);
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
  let keptRows = 0;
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
