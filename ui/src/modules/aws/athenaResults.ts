// Bounded cursor-page cache + SQL completion builders for Athena.

import type { Completion, CompletionContext, CompletionResult } from '@codemirror/autocomplete';
import type { AthenaTable, QueryResult } from '../../lib/api/types';

/** Preserve every value when e.g. a join emits two columns named id. */
export function athenaCsvRows(result: QueryResult): Record<string, unknown>[] {
  const used = new Set<string>();
  const names = result.columns.map(({ name }) => {
    let key = name;
    for (let n = 2; used.has(key); n++) key = `${name}_${n}`;
    used.add(key);
    return key;
  });
  return result.rows.map(row => Object.fromEntries(names.map((name, i) => [name, row[i]])));
}

const ATHENA_KEYWORDS = [
  'SELECT', 'FROM', 'WHERE', 'GROUP BY', 'ORDER BY', 'LIMIT', 'JOIN', 'LEFT JOIN', 'INNER JOIN', 'ON', 'AS',
  'AND', 'OR', 'NOT', 'IN', 'IS NULL', 'IS NOT NULL', 'DISTINCT', 'COUNT', 'SUM', 'AVG', 'MIN', 'MAX',
  'HAVING', 'UNION ALL', 'WITH', 'CASE', 'WHEN', 'THEN', 'ELSE', 'END', 'CAST', 'DATE', 'TIMESTAMP',
  'SHOW TABLES', 'SHOW DATABASES', 'DESCRIBE', 'CREATE TABLE', 'MSCK REPAIR TABLE', 'UNNEST', 'CROSS JOIN',
  'date_trunc', 'date_add', 'from_unixtime', 'to_unixtime', 'json_extract_scalar', 'approx_distinct',
  'regexp_like', 'split_part', 'lower', 'upper', 'coalesce', 'try_cast', 'element_at', 'cardinality',
];
const KEYWORD_COMPLETIONS: Completion[] = ATHENA_KEYWORDS.map((k) => ({ label: k, type: 'keyword', boost: -1 }));
const TOKEN_RE = /[\w.]*$/;

export interface AthenaCatalogLike {
  databases: string[];
  tables: Record<string, AthenaTable[]>;
}

export function buildAthenaCompletions(cat: AthenaCatalogLike | null, database: string): Completion[] {
  const options: Completion[] = [];
  if (cat) {
    for (const d of cat.databases) options.push({ label: d, type: 'namespace', detail: 'database' });
    for (const t of cat.tables[database] ?? []) {
      options.push({ label: t.name, type: 'class', detail: `table · ${database}`, boost: 1 });
      for (const c of t.columns) options.push({ label: c.name, type: 'property', detail: `${t.name}.${c.type}` });
    }
    for (const [db, ts] of Object.entries(cat.tables)) {
      if (db === database) continue;
      for (const t of ts) options.push({ label: t.name, type: 'class', detail: `table · ${db}`, apply: `${db}.${t.name}` });
    }
  }
  return options.concat(KEYWORD_COMPLETIONS);
}

export function resolveAthenaCompletion(
  ctx: CompletionContext,
  cat: AthenaCatalogLike | null,
  database: string,
  unqualified: Completion[],
): CompletionResult | null {
  const before = ctx.matchBefore(TOKEN_RE);
  const word = before?.text ?? '';
  if (!ctx.explicit && word.length === 0) return null;
  const dot = word.lastIndexOf('.');
  const qualifier = dot >= 0 ? word.slice(0, dot) : '';
  const from = before ? before.from + (dot >= 0 ? dot + 1 : 0) : ctx.pos;
  if (!qualifier) {
    return unqualified.length ? { from, options: unqualified, validFor: /^[\w]*$/ } : null;
  }
  const options: Completion[] = [];
  if (cat) {
    const q = qualifier.split('.');
    const dbName = q.length === 2 ? q[0] : cat.databases.includes(q[0]) ? q[0] : database;
    const tableName = q.length === 2 ? q[1] : cat.databases.includes(q[0]) ? null : q[0];
    if (tableName) {
      const t = (cat.tables[dbName] ?? []).find((x) => x.name === tableName);
      for (const c of t?.columns ?? []) options.push({ label: c.name, type: 'property', detail: c.type, boost: 2 });
    } else {
      for (const t of cat.tables[dbName] ?? []) options.push({ label: t.name, type: 'class', detail: t.type ?? 'table', boost: 2 });
    }
  }
  return options.length ? { from, options, validFor: /^[\w]*$/ } : null;
}

export const ATHENA_MAX_CACHED_PAGES = 5;
export const ATHENA_MAX_CACHED_BYTES = 12 * 1024 * 1024;

export interface AthenaPageEntry {
  pageNumber: number;
  result: QueryResult;
  nextToken: string | null;
  bytes: number;
}

export interface AthenaPageState {
  pages: AthenaPageEntry[];
  currentIndex: number;
  totalRowsSeen: number;
  evictedPages: number;
}

export function estimateQueryResultBytes(r: QueryResult): number {
  let bytes = 256 + r.columns.length * 48;
  for (const row of r.rows) {
    bytes += 32;
    for (const cell of row) {
      if (typeof cell === 'string') bytes += cell.length * 2 + 16;
      else bytes += 16;
    }
  }
  return bytes;
}

export function createAthenaPages(first: QueryResult, nextToken: string | null): AthenaPageState {
  const bytes = estimateQueryResultBytes(first);
  return {
    pages: [{ pageNumber: 1, result: first, nextToken, bytes }],
    currentIndex: 0,
    totalRowsSeen: first.rows.length,
    evictedPages: 0,
  };
}

export function appendAthenaPage(
  state: AthenaPageState,
  page: QueryResult,
  nextToken: string | null,
  maxPages = ATHENA_MAX_CACHED_PAGES,
  maxBytes = ATHENA_MAX_CACHED_BYTES,
): AthenaPageState {
  const lastNum = state.pages[state.pages.length - 1]?.pageNumber ?? 0;
  const entry: AthenaPageEntry = {
    pageNumber: lastNum + 1,
    result: page,
    nextToken,
    bytes: estimateQueryResultBytes(page),
  };
  const pages = [...state.pages, entry];
  let totalBytes = pages.reduce((n, p) => n + p.bytes, 0);
  let evicted = state.evictedPages;
  while (pages.length > 1 && (pages.length > maxPages || totalBytes > maxBytes)) {
    const dropped = pages.shift()!;
    totalBytes -= dropped.bytes;
    evicted += 1;
  }
  return {
    pages,
    currentIndex: pages.length - 1,
    totalRowsSeen: state.totalRowsSeen + page.rows.length,
    evictedPages: evicted,
  };
}

export function stepAthenaPage(state: AthenaPageState, delta: -1 | 1): AthenaPageState {
  const next = state.currentIndex + delta;
  if (next < 0 || next >= state.pages.length) return state;
  return { ...state, currentIndex: next };
}

export function currentAthenaPage(state: AthenaPageState | null): AthenaPageEntry | null {
  if (!state || state.pages.length === 0) return null;
  return state.pages[state.currentIndex] ?? null;
}

export function hasNextAthenaPage(state: AthenaPageState | null): boolean {
  if (!state || state.pages.length === 0) return false;
  if (state.currentIndex < state.pages.length - 1) return true;
  return Boolean(state.pages[state.currentIndex]?.nextToken);
}

export function hasPrevAthenaPage(state: AthenaPageState | null): boolean {
  return Boolean(state && state.currentIndex > 0);
}
