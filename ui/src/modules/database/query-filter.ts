// Turn a clicked result cell (column + value) into a filtered query by splicing a
// condition into the CURRENT query text — powering the "Query by value" (replace
// the WHERE / find-filter) and "Add to query" (AND it on) cell actions.
//
// SQL (MySQL / ClickHouse / Postgres): delegates to the SAME top-level parser
// the quick-filter chips use (`splitStatement` / `rewriteWhere` from the
// database store, `condToSql` / `toFilterVal` from `filter-chips.ts`) so there
// is ONE WHERE-splicer, one keyword list, and one set of per-engine quoting
// rules (`sql-dialect.ts`) — no second implementation to drift.
// The only genuinely new SQL logic here is ANDing a condition onto an existing
// freeform WHERE (with OR-precedence parenthesization).
//
// Mongo: merge/replace the first argument (the filter object) of
// `db.<coll>.find(<filter>[, …])` — there is no existing Mongo splicer to reuse.
// The same splicer takes a whole `{…}` object from the filter bar
// (`applyMongoFilterObject`) instead of one column/value pair.
//
// Nothing here runs a query; the caller writes the result into the editor +
// clipboard and lets the user press Run (the filter bar runs its rewrite
// itself — that is its whole point).

import { splitStatement, rewriteWhere } from '../../lib/stores/database.svelte';
import { condToSql, toFilterVal } from '../../lib/database/filter-chips';
import { looksLikeMongoshScript } from '../../lib/database/sql-util';

export type FilterMode = 'set' | 'and';

// ── SQL ──────────────────────────────────────────────────────────────────────

/** `col = <literal>` (or `col IS NULL`) for the engine — the chip renderer,
 *  so "Query by value" quotes identifiers, strings and booleans exactly like a
 *  quick-filter chip (`"col"` / no backslash doubling / TRUE on Postgres). */
function sqlEquals(column: string, value: unknown, engine: 'mysql' | 'clickhouse' | 'postgres'): string {
  return condToSql({ kind: 'col', column, op: 'in', values: [toFilterVal(value)] }, engine);
}

/** True when `body` has a top-level (depth-0, outside strings/comments) ` OR ` —
 *  used to parenthesize an existing WHERE before ANDing a new term so operator
 *  precedence is preserved. */
function hasTopLevelOr(body: string): boolean {
  const n = body.length;
  let depth = 0;
  let i = 0;
  while (i < n) {
    const c = body[i];
    if (c === "'" || c === '"' || c === '`') {
      const q = c;
      i++;
      while (i < n) {
        if (body[i] === q) {
          if (body[i + 1] === q) {
            i += 2;
            continue;
          }
          i++;
          break;
        }
        i++;
      }
      continue;
    }
    if (c === '-' && body[i + 1] === '-') {
      while (i < n && body[i] !== '\n') i++;
      continue;
    }
    if (c === '/' && body[i + 1] === '*') {
      i += 2;
      while (i < n && !(body[i] === '*' && body[i + 1] === '/')) i++;
      i += 2;
      continue;
    }
    if (c === '(') {
      depth++;
      i++;
      continue;
    }
    if (c === ')') {
      depth = Math.max(0, depth - 1);
      i++;
      continue;
    }
    if (
      depth === 0 &&
      (c === 'o' || c === 'O') &&
      (body[i + 1] === 'r' || body[i + 1] === 'R') &&
      // Word boundary on BOTH sides (any non-identifier char, like the store's
      // scanTopLevel) — so `OR(`/`)OR` count, but `color`/`editor`/`for` don't.
      (i === 0 || !/[A-Za-z0-9_]/.test(body[i - 1])) &&
      (i + 2 >= n || !/[A-Za-z0-9_]/.test(body[i + 2]))
    ) {
      return true;
    }
    i++;
  }
  return false;
}

/** Splice `\`column\` = value` into a SQL query's WHERE, reusing the chip parser.
 *  'set' replaces the WHERE body; 'and' ANDs onto the existing one (or creates
 *  it). Returns null when the statement can't be safely parsed (no top-level
 *  FROM, a PREWHERE, a non-SELECT, or multiple statements) — same contract as the
 *  quick-filter chips — so the caller can hide the menu items. */
export function applySqlFilter(
  sql: string,
  column: string,
  value: unknown,
  mode: FilterMode,
  engine: 'mysql' | 'clickhouse' | 'postgres' = 'mysql',
): string | null {
  const core = sql.trim().replace(/;\s*$/, '');
  const parts = splitStatement(core);
  if (!parts) return null;
  const cond = sqlEquals(column, value, engine);
  if (!cond) return null;
  let newBody: string;
  if (mode === 'and' && parts.whereBody) {
    const existing = hasTopLevelOr(parts.whereBody) ? `(${parts.whereBody})` : parts.whereBody;
    newBody = `${existing} AND ${cond}`;
  } else {
    newBody = cond;
  }
  return rewriteWhere(sql, newBody);
}

// ── Mongo find-filter splicing ───────────────────────────────────────────────

/** JSON for a Mongo value. `_id` + 24-hex string → `{"$oid": …}` (matches the
 *  edit adapter's `mongoIdFilterFor` in edit-mongo.ts); everything else →
 *  strict JSON. */
export function mongoValueJson(col: string, v: unknown): string {
  if (v === undefined) return 'null';
  if (typeof v === 'bigint') return String(v); // JSON.stringify throws on bigint
  if (col === '_id' && typeof v === 'string' && /^[a-f0-9]{24}$/i.test(v)) {
    return `{"$oid": ${JSON.stringify(v)}}`;
  }
  try {
    return JSON.stringify(v);
  } catch {
    return JSON.stringify(String(v));
  }
}

/** `"col": <json>` — a single field for a Mongo find filter (keys JSON-quoted;
 *  the daemon's tolerant Mongo parser accepts that). */
export function mongoCondition(col: string, v: unknown): string {
  return `${JSON.stringify(col)}: ${mongoValueJson(col, v)}`;
}

/** Advance past a JS string literal starting at `i` (a quote). */
function skipJsString(s: string, i: number): number {
  const q = s[i];
  let j = i + 1;
  while (j < s.length) {
    if (s[j] === '\\') {
      j += 2;
      continue;
    }
    if (s[j] === q) {
      j += 1;
      break;
    }
    j += 1;
  }
  return j;
}

/** Advance past a `/regex/flags` literal starting at `i` (a `/`). Handles
 *  escapes and `[…]` char classes (where `/` is literal). */
function skipRegex(s: string, i: number): number {
  let j = i + 1;
  let inClass = false;
  while (j < s.length) {
    const c = s[j];
    if (c === '\\') {
      j += 2;
      continue;
    }
    if (c === '[') inClass = true;
    else if (c === ']') inClass = false;
    else if (c === '/' && !inClass) {
      j++;
      break;
    }
    j++;
  }
  while (j < s.length && /[a-z]/i.test(s[j])) j++; // flags
  return j;
}

/** Is the `/` at `i` the start of a regex literal (vs. division)? Regex follows
 *  an opener / operator / start, not a value. */
function regexStartsAt(s: string, i: number): boolean {
  let k = i - 1;
  while (k >= 0 && /\s/.test(s[k])) k--;
  if (k < 0) return true;
  return '([{,:=!&|?+-*%<>~^'.includes(s[k]);
}

/** Index of the bracket matching the one opened at `openIdx`, aware of strings,
 *  comments, and `/regex/` literals. Returns -1 when unbalanced. */
function matchBracket(s: string, openIdx: number): number {
  const open = s[openIdx];
  const close = open === '(' ? ')' : open === '{' ? '}' : ']';
  let depth = 0;
  let i = openIdx;
  while (i < s.length) {
    const c = s[i];
    if (c === "'" || c === '"' || c === '`') {
      i = skipJsString(s, i);
      continue;
    }
    if (c === '/' && s[i + 1] === '/') {
      while (i < s.length && s[i] !== '\n') i++;
      continue;
    }
    if (c === '/' && s[i + 1] === '*') {
      i += 2;
      while (i < s.length && !(s[i] === '*' && s[i + 1] === '/')) i++;
      i += 2;
      continue;
    }
    if (c === '/' && regexStartsAt(s, i)) {
      i = skipRegex(s, i);
      continue;
    }
    if (c === open) depth++;
    else if (c === close) {
      depth--;
      if (depth === 0) return i;
    }
    i++;
  }
  return -1;
}

/** Combine two non-empty Mongo filter objects with `$and` so duplicate keys
 *  (e.g. filtering twice on the same field or combining `$or` with a field)
 *  never silently overwrite each other. */
function andMongoObjects(existingObj: string, addedObj: string): string {
  const existingBody = objectBody(existingObj);
  const addedBody = objectBody(addedObj);
  if (!existingBody) return addedObj;
  if (!addedBody) return existingObj;
  // If existing is already `{ "$and": [ ... ] }` (single top-level $and), append to it.
  const andHead = /^\s*(?:"\$and"|'\$and'|\$and)\s*:\s*\[/.exec(existingBody);
  if (andHead) {
    const arrStart = andHead[0].length - 1;
    const arrEnd = matchBracket(existingBody, arrStart);
    if (arrEnd >= 0 && existingBody.slice(arrEnd + 1).trim() === '') {
      const items = existingBody.slice(arrStart + 1, arrEnd).trim().replace(/,\s*$/, '');
      return items ? `{ "$and": [${items}, ${addedObj}] }` : `{ "$and": [${addedObj}] }`;
    }
  }
  return `{ "$and": [${existingObj}, ${addedObj}] }`;
}

/** Merge/replace the first argument (the filter object) of `db.<coll>.find(…)`.
 *  'set' → the filter becomes `{ <cond> }`; 'and' → `<cond>` is combined via
 *  `$and` so duplicate keys are never created. Returns null when there is no
 *  recognizable `find(...)` whose first argument is empty or an object literal. */
export function applyMongoFilter(
  sql: string,
  col: string,
  v: unknown,
  mode: FilterMode,
): string | null {
  const cond = mongoCondition(col, v);
  const re = /\.find\b/gi;
  let m: RegExpExecArray | null;
  while ((m = re.exec(sql)) !== null) {
    let i = m.index + m[0].length;
    while (i < sql.length && /\s/.test(sql[i])) i++;
    if (sql[i] !== '(') continue;
    const closeParen = matchBracket(sql, i);
    if (closeParen < 0) return null;
    const argStart = i + 1;
    const argEnd = closeParen; // index of ')'
    if (sql.slice(argStart, argEnd).trim().length === 0) {
      return sql.slice(0, argStart) + `{ ${cond} }` + sql.slice(argEnd);
    }
    let k = argStart;
    while (k < argEnd && /\s/.test(sql[k])) k++;
    if (sql[k] !== '{') return null; // first arg isn't an object literal
    const objEnd = matchBracket(sql, k); // index of '}'
    if (objEnd < 0) return null;
    if (mode === 'set') {
      return sql.slice(0, k) + `{ ${cond} }` + sql.slice(objEnd + 1);
    }
    const existingObj = sql.slice(k, objEnd + 1);
    const merged = andMongoObjects(existingObj, `{ ${cond} }`);
    return sql.slice(0, k) + merged + sql.slice(objEnd + 1);
  }
  return null;
}

/** True when `src` (trimmed) is exactly one balanced `{ … }` object literal —
 *  string / comment / regex aware, like the splicer. `{}` counts. */
export function isBalancedObject(src: string): boolean {
  const t = src.trim();
  if (t[0] !== '{') return false;
  return matchBracket(t, 0) === t.length - 1;
}

/** Extract the first argument filter object from a single `db.<coll>.find(...)`,
 *  or null when the statement is not a supported find call. */
export function extractMongoFilterObject(sql: string): string | null {
  const t = sql.trim();
  if (/;\s*\S/.test(t.replace(/;\s*$/, ''))) return null;
  if (looksLikeMongoshScript(t)) return null;
  const m = t.match(/^db\.[A-Za-z0-9_$.-]+\.find\s*\(/i);
  if (!m) return null;
  const open = m[0].length - 1;
  const closeParen = matchBracket(t, open);
  if (closeParen < 0) return null;
  const argStart = open + 1;
  if (t.slice(argStart, closeParen).trim().length === 0) return '{}';
  let k = argStart;
  while (k < closeParen && /\s/.test(t[k])) k++;
  if (t[k] !== '{') return null;
  const objEnd = matchBracket(t, k);
  if (objEnd < 0) return null;
  return t.slice(k, objEnd + 1).trim();
}

/** Strip the outer braces of a `{ … }` literal and any trailing comma, for
 *  merging two object bodies: `{ a: 1, }` → `a: 1`. */
function objectBody(src: string): string {
  return src.trim().slice(1, -1).trim().replace(/,\s*$/, '');
}

/** The filter bar's rewrite: replace (`set`) or `$and` (`and`) a whole
 *  `{ … }` object into the first argument of the statement's `find(...)`. */
export function applyMongoFilterObject(
  sql: string,
  filterSrc: string,
  mode: FilterMode,
): string | null {
  const t = sql.trim();
  if (/;\s*\S/.test(t.replace(/;\s*$/, ''))) return null; // a batch
  if (looksLikeMongoshScript(t)) return null;
  const m = t.match(/^db\.[A-Za-z0-9_$.-]+\.find\s*\(/i);
  if (!m) return null;
  const filter = filterSrc.trim();
  if (!isBalancedObject(filter)) return null;
  const open = m[0].length - 1; // index of '('
  const closeParen = matchBracket(t, open);
  if (closeParen < 0) return null;
  const argStart = open + 1;
  if (t.slice(argStart, closeParen).trim().length === 0) {
    return t.slice(0, argStart) + filter + t.slice(closeParen);
  }
  let k = argStart;
  while (k < closeParen && /\s/.test(t[k])) k++;
  if (t[k] !== '{') return null; // first arg isn't an object literal
  const objEnd = matchBracket(t, k);
  if (objEnd < 0) return null;
  let next = filter;
  if (mode === 'and') {
    const existingObj = t.slice(k, objEnd + 1);
    next = andMongoObjects(existingObj, filter);
  }
  return t.slice(0, k) + next + t.slice(objEnd + 1);
}

// ── Dispatcher ───────────────────────────────────────────────────────────────

/** Build the filtered query for the given engine, or null when nothing sensible
 *  can be produced (empty base, a non-SELECT SQL statement, or a Mongo statement
 *  that isn't a `find`). The caller hides the menu items when this returns null. */
export function buildFilteredQuery(
  engine: 'mysql' | 'clickhouse' | 'postgres' | 'mongodb',
  currentSql: string,
  col: string,
  v: unknown,
  mode: FilterMode,
): string | null {
  const sql = currentSql ?? '';
  if (!sql.trim()) return null;
  if (engine === 'mongodb') return applyMongoFilter(sql, col, v, mode);
  return applySqlFilter(sql, col, v, mode, engine);
}
