// Pure SQL text helpers for the query editor: split a multi-statement buffer on
// top-level `;`, find the statement under the cursor, and detect/substitute
// query variables (`:name` / `{name}` / `{{name}}`) — all QUOTE- and
// COMMENT-aware so a `;` or a `:token` inside a string/comment is never
// mistaken for code.
//
// These power "run only the selected/current statement" and "query-level
// variables" without touching the server. Kept dependency-free + pure so they're
// trivially testable and reusable.

import { escapeSqlText, obviousWriteVerb, pgSpanEnd, type SplitMode } from './sql-dialect.ts';

export type { SplitMode } from './sql-dialect.ts';

/**
 * Mark every character position as "code" (1) or "inside a string/comment"
 * (0). `pg` mode uses the Postgres lexing in `sql-dialect.ts` (no `#`
 * comments, `\` only escapes in `E'…'`, dollar quotes, nested comments). Handles `'…'`, `"…"`, `` `…` `` strings (with doubled-quote AND
 * backslash escapes — covers MySQL's default mode and standard SQL), `--`/`#`
 * line comments, and `/* … *​/` block comments.
 */
function codeMask(sql: string, mode: SplitMode = 'sql'): Uint8Array {
  const n = sql.length;
  // A byte per char (1 = code): a memset fill, 4–8× smaller than boolean[].
  const mask = new Uint8Array(n).fill(1);
  let i = 0;
  const off = (a: number, b: number) => {
    mask.fill(0, a, Math.min(b, n));
  };
  if (mode === 'pg') {
    while (i < n) {
      const e = pgSpanEnd(sql, i);
      if (e < 0) {
        i++;
        continue;
      }
      off(i, e);
      i = e;
    }
    return mask;
  }
  while (i < n) {
    const c = sql[i];
    const c2 = i + 1 < n ? sql[i + 1] : '';
    // line comments: -- … or # … (to end of line)
    if ((c === '-' && c2 === '-') || c === '#') {
      let j = i;
      while (j < n && sql[j] !== '\n') j++;
      off(i, j);
      i = j;
      continue;
    }
    // block comment: /* … */
    if (c === '/' && c2 === '*') {
      let j = i + 2;
      while (j < n && !(sql[j] === '*' && sql[j + 1] === '/')) j++;
      j = Math.min(n, j + 2);
      off(i, j);
      i = j;
      continue;
    }
    // string literal: ' " ` (backtick is NOT a string delimiter in redis/line mode)
    if (c === "'" || c === '"' || (mode !== 'line' && c === '`')) {
      const q = c;
      let j = i + 1;
      while (j < n) {
        if (sql[j] === '\\') {
          j += 2;
          continue;
        } // backslash escape (MySQL)
        if (sql[j] === q) {
          if (sql[j + 1] === q) {
            j += 2;
            continue;
          } // doubled-quote escape ('' "")
          j += 1;
          break;
        }
        j += 1;
      }
      off(i, j);
      i = j;
      continue;
    }
    i += 1;
  }
  return mask;
}

/**
 * Unwrap Java/MyBatis-style SQL string concatenation into plain SQL, e.g.
 *
 *   "SELECT * FROM " + ${table} +
 *   "WHERE id = #{id}"      →   SELECT * FROM  ${table}  WHERE id = #{id}
 *
 * Only acts when there are ≥2 code-level double-quoted segments AND a code-level
 * `+` (the hallmark of string building) — so ordinary SQL (a lone quoted
 * identifier, a `a + b` expression) is returned untouched. Double-quoted segments
 * become their unescaped inner text; a `+` joiner becomes a single space; other
 * quoted strings (`'…'` / `` `…` ``) are preserved verbatim. Placeholders
 * (`${x}` / `#{x}` / `:x` / `{x}`) inside or between segments are left intact for
 * the formatter (and later variable substitution).
 */
export function stripJavaStringConcat(sql: string): string {
  const n = sql.length;
  // Pass 1: detect. Count code-level double-quoted segments and `+`.
  let quoteSegs = 0;
  let codePlus = 0;
  for (let i = 0; i < n; ) {
    const c = sql[i];
    if (c === '"' || c === "'" || c === '`') {
      let j = i + 1;
      while (j < n) {
        if (sql[j] === '\\') { j += 2; continue; }
        if (sql[j] === c) { j++; break; }
        j++;
      }
      if (c === '"') quoteSegs++;
      i = j;
      continue;
    }
    if (c === '+') codePlus++;
    i++;
  }
  if (quoteSegs < 2 || codePlus < 1) return sql;

  // Pass 2: unwrap.
  let out = '';
  for (let i = 0; i < n; ) {
    const c = sql[i];
    if (c === '"') {
      let j = i + 1;
      let inner = '';
      while (j < n) {
        if (sql[j] === '\\') {
          const e = sql[j + 1] ?? '';
          inner += e === 'n' ? '\n' : e === 't' ? '\t' : e;
          j += 2;
          continue;
        }
        if (sql[j] === '"') { j++; break; }
        inner += sql[j];
        j++;
      }
      out += inner;
      i = j;
      continue;
    }
    if (c === "'" || c === '`') {
      // Preserve other-quoted strings verbatim.
      out += c;
      let j = i + 1;
      while (j < n) {
        if (sql[j] === '\\') { out += sql[j] + (sql[j + 1] ?? ''); j += 2; continue; }
        out += sql[j];
        if (sql[j] === c) { j++; break; }
        j++;
      }
      i = j;
      continue;
    }
    if (c === '+') { out += ' '; i++; continue; }
    out += c;
    i++;
  }
  return out;
}

/**
 * Replace query placeholders (`${name}` / `#{name}` / `:name` / `{{name}}` /
 * `{name}`) with inert identifier tokens so a formatter (sql-formatter) doesn't
 * choke on them (`#{…}` reads as a MySQL line comment; `${…}` / `:name` /
 * `{name}` are parse errors). Restore with [`unmaskQueryPlaceholders`] after
 * formatting. The token carries a trailing `z` delimiter so `ottoph1z` can't
 * match inside `ottoph10z`. The `{{name}}` alternative sits BEFORE `{name}` so
 * a mustache placeholder is masked whole (never as `{` + `{name}` + `}`).
 */
export function maskQueryPlaceholders(sql: string): { masked: string; tokens: string[] } {
  const tokens: string[] = [];
  const masked = sql.replace(
    /#\{[^}]*\}|\$\{[^}]*\}|:[A-Za-z_]\w*|\{\{[A-Za-z_]\w*\}\}|\{[A-Za-z_]\w*\}/g,
    (m) => {
      const id = `ottoph${tokens.length}z`;
      tokens.push(m);
      return id;
    },
  );
  return { masked, tokens };
}

const PLACEHOLDER_TOKEN_RE = /ottoph(\d+)z/gi;

/** Inverse of [`maskQueryPlaceholders`] — restore the original placeholders. */
export function unmaskQueryPlaceholders(sql: string, tokens: string[]): string {
  if (tokens.length === 0) return sql;
  return sql.replace(PLACEHOLDER_TOKEN_RE, (m, idx: string) => {
    const n = Number(idx);
    return n < tokens.length ? tokens[n] : m;
  });
}


/** Statement segments (offsets INCLUDE the trailing delimiter), covering [0, len]. */
function segments(sql: string, mode: SplitMode = 'sql'): { from: number; to: number }[] {
  const segs: { from: number; to: number }[] = [];
  let start = 0;
  if (mode === 'line') {
    // Redis: each line is a command. Newlines aren't valid inside a command, so
    // a plain line split is correct (and quotes can't span lines here).
    for (let i = 0; i < sql.length; i++) {
      if (sql[i] === '\n') {
        segs.push({ from: start, to: i + 1 });
        start = i + 1;
      }
    }
  } else {
    const mask = codeMask(sql, mode);
    for (let i = 0; i < sql.length; i++) {
      if (sql[i] === ';' && mask[i]) {
        segs.push({ from: start, to: i + 1 });
        start = i + 1;
      }
    }
  }
  segs.push({ from: start, to: sql.length });
  return segs;
}

const stripTrailingSemi = (s: string) => s.replace(/;\s*$/, '').trim();

/** MySQL client directives carry parser state across statements. Send the
 * whole buffer so Run inside a routine cannot execute a body fragment alone.
 * The server removes directives and splits on their selected delimiter. */
function hasMysqlDelimiter(sql: string, mode: SplitMode): boolean {
  if (mode !== 'sql' || !/^\s*delimiter[ \t]+[^\r\n]+$/im.test(sql)) return false;
  const mask = codeMask(sql, mode);
  const lines = /^[ \t]*delimiter[ \t]+[^\r\n]+$/gim;
  for (const match of sql.matchAll(lines)) {
    const start = match.index + match[0].search(/\S/);
    if (mask[start]) return true;
  }
  return false;
}

/**
 * Non-empty statement count — drives the editor's "Run all" affordance (the
 * plain Run intentionally narrows to selection / statement-at-cursor).
 */
export function countStatements(sql: string, mode: SplitMode = 'sql'): number {
  if (hasMysqlDelimiter(sql, mode)) return 1;
  return segments(sql, mode).filter((s) => stripTrailingSemi(sql.slice(s.from, s.to))).length;
}

/** One statement that is not an obvious write: safe to repeat without a
 *  question, as the released-result "Re-run" does (C-082). */
export function isSingleRead(sql: string, mode: SplitMode = 'sql'): boolean {
  return countStatements(sql, mode) === 1 && !obviousWriteVerb(sql);
}

/** The 1-based line where statement `i` of the batch `ran` starts in the
 *  editor `buffer`, or null once the buffer no longer holds it (Messages). */
export function statementLine(buffer: string, ran: string, i: number, mode: SplitMode = 'sql'): number | null {
  const parts = codeStatements(ran, mode);
  if (!parts[i]) return null;
  let at = -1;
  for (const s of parts.slice(0, i + 1)) if ((at = buffer.indexOf(s.text.slice(s.code.search(/\S/)).trim(), at + 1)) < 0) return null;
  return buffer.slice(0, at).split('\n').length;
}

/** Each statement that holds code, as written (`text`) and with its strings,
 *  quoted names and comments blanked to spaces (`code`, same offsets) — what
 *  a keyword classifier reads, so `'… where …'` or `-- DROP …` never count.
 *  A comment-only segment runs nothing and is skipped. Not for `line` mode. */
export function codeStatements(sql: string, mode: SplitMode = 'sql'): { text: string; code: string }[] {
  if (mode === 'line') return [];
  const mask = codeMask(sql, mode);
  const out: { text: string; code: string }[] = [];
  for (const { from, to } of segments(sql, mode)) {
    let code = '';
    for (let i = from; i < to; i++) code += mask[i] ? sql[i] : ' ';
    if (stripTrailingSemi(code)) out.push({ text: sql.slice(from, to), code });
  }
  return out;
}

/** JS whitespace (the set `String.prototype.trim` and `\s` strip). */
function isWs(c: number): boolean {
  if (c <= 32) return c === 32 || (c >= 9 && c <= 13);
  if (c < 0xa0) return false;
  return (
    c === 0xa0 || c === 0x1680 || (c >= 0x2000 && c <= 0x200a) || c === 0x2028 ||
    c === 0x2029 || c === 0x202f || c === 0x205f || c === 0x3000 || c === 0xfeff
  );
}
const isWord = (c: number) =>
  (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 95;
const isIdentStart = (c: number) => (c >= 65 && c <= 90) || (c >= 97 && c <= 122) || c === 95;

/**
 * `countStatements` + `extractVars` in ONE allocation-free pass (no mask array,
 * no per-segment slices; quoted spans are skipped with `indexOf`). Identical
 * results by construction — the same quote/escape/comment rules as `codeMask`,
 * the same `:name` / `{name}` / `{{name}}` rules as `matchVars`, the same
 * "non-empty after stripTrailingSemi" rule as `countStatements` — and pinned by
 * a differential test (ui/unit/dbSqlScan.test.ts). This is what the editor
 * derives the "Run all" count and the Variables bar from while you type; the
 * run path still re-extracts from the statement it actually executes.
 */
export function analyzeStatement(
  sql: string,
  mode: SplitMode = 'sql',
): { count: number; vars: string[] } {
  const n = sql.length;
  const line = mode === 'line';
  const vars: string[] = [];
  let seen: Set<string> | null = null;
  const add = (name: string) => {
    seen ??= new Set();
    if (!seen.has(name)) {
      seen.add(name);
      vars.push(name);
    }
  };
  // Statement count. sql: a segment ends at a CODE `;` and counts when it holds
  // any non-whitespace besides that `;` (comments included, as trim() sees them).
  // line: a line counts unless it is blank or a lone `;` (stripTrailingSemi).
  let count = 0;
  let segHas = false; // sql: segment has content
  let lineNonWs = 0; // line: non-ws chars on the current line
  let lineLast = 0; // line: last non-ws char code
  const endLine = () => {
    if (lineNonWs > 1 || (lineNonWs === 1 && lineLast !== 59)) count++;
    lineNonWs = 0;
  };
  // `line` mode counts per physical line independently of string/comment state,
  // so its per-char bookkeeping runs for every char, including skipped spans.
  const lineTrack = (from: number, to: number) => {
    for (let k = from; k < to && k < n; k++) {
      const d = sql.charCodeAt(k);
      if (d === 10) endLine();
      else if (!isWs(d)) {
        lineNonWs++;
        lineLast = d;
      }
    }
  };
  // Next backslash at/after the scan point (-1 = none left); refreshed lazily.
  let nextBs = sql.indexOf('\\');
  let i = 0;
  while (i < n) {
    const c = sql.charCodeAt(i);
    const c2 = i + 1 < n ? sql.charCodeAt(i + 1) : -1;
    let j = -1; // end of a skipped string/comment span
    if (mode === 'pg') {
      j = pgSpanEnd(sql, i);
    } else if ((c === 45 && c2 === 45) || c === 35) {
      const e = sql.indexOf('\n', i);
      j = e < 0 ? n : e;
    } else if (c === 47 && c2 === 42) {
      const e = sql.indexOf('*/', i + 2);
      j = e < 0 ? n : e + 2;
    } else if (c === 39 || c === 34 || (!line && c === 96)) {
      // Quoted span: jump between quote chars with indexOf (native memchr)
      // rather than walking each char; a backslash escapes the next char and a
      // doubled quote is a literal quote (codeMask's rules).
      const q = c === 39 ? "'" : c === 34 ? '"' : '`';
      j = i + 1;
      for (;;) {
        const e = sql.indexOf(q, j);
        if (e < 0) {
          j = n;
          break;
        }
        if (nextBs >= 0 && nextBs < j) nextBs = sql.indexOf('\\', j);
        if (nextBs >= 0 && nextBs < e) {
          j = nextBs + 2;
          continue;
        }
        if (e + 1 < n && sql.charCodeAt(e + 1) === c) {
          j = e + 2;
          continue;
        }
        j = e + 1;
        break;
      }
      if (j > n) j = n;
    }
    if (j >= 0) {
      segHas = true;
      if (line) lineTrack(i, j);
      i = j;
      continue;
    }
    // Code position.
    if (c === 58 && isIdentStart(c2)) {
      const p = i > 0 ? sql.charCodeAt(i - 1) : -1;
      let e = i + 2;
      while (e < n && isWord(sql.charCodeAt(e))) e++;
      if (!(isWord(p) || p === 58 || p === 125 || p === 34 || p === 39 || p === 96 || p === 91)) add(sql.slice(i + 1, e));
    } else if (c === 123 && !line) {
      if (c2 === 123) {
        // {{name}}
        if (i + 2 < n && isIdentStart(sql.charCodeAt(i + 2))) {
          let e = i + 3;
          while (e < n && isWord(sql.charCodeAt(e))) e++;
          if (sql.charCodeAt(e) === 125 && sql.charCodeAt(e + 1) === 125) add(sql.slice(i + 2, e));
        }
      } else if (isIdentStart(c2) && !(i > 0 && sql.charCodeAt(i - 1) === 123)) {
        // {name} (the inner `{name}` of a `{{name}}` is skipped by the prev check)
        let e = i + 2;
        while (e < n && isWord(sql.charCodeAt(e))) e++;
        if (sql.charCodeAt(e) === 125) add(sql.slice(i + 1, e));
      }
    }
    if (line) {
      if (c === 10) endLine();
      else if (!isWs(c)) {
        lineNonWs++;
        lineLast = c;
      }
    } else if (c === 59) {
      if (segHas) count++;
      segHas = false;
    } else if (!isWs(c)) {
      segHas = true;
    }
    i++;
  }
  if (line) endLine();
  else if (segHas) count++;
  return { count: hasMysqlDelimiter(sql, mode) ? 1 : count, vars };
}

/**
 * Where the statement containing `cursor` sits: `from`/`to` offsets in `sql`
 * and its `text` (trimmed, no trailing `;`). With a single statement, that
 * one. A statement owns the rest of the line its `;` ends on, a trailing
 * comment included, so a caret there picks it. A segment holding only comments
 * is never a statement. In trailing whitespace after the last statement it is
 * the nearest preceding one; on a blank line between two statements there is
 * none (null) — Run must not guess.
 */
export function statementRangeAtCursor(
  sql: string,
  cursor: number,
  mode: SplitMode = 'sql',
): { from: number; to: number; text: string } | null {
  const mask = mode === 'line' ? null : codeMask(sql, mode);
  /** No code in [a, b): only whitespace, comments and `;`. */
  const blank = (a: number, b: number): boolean => {
    for (let i = a; i < b; i++) if ((!mask || mask[i]) && !isWs(sql.charCodeAt(i)) && sql[i] !== ';') return false;
    return true;
  };
  const span = (a: number, b: number) => {
    // The rest of the line a `;` ends belongs to that statement, not this one.
    const nl = sql.indexOf('\n', a);
    if (mask && sql[a - 1] === ';' && nl >= 0 && nl < b && mask[nl] && blank(a, nl)) a = nl + 1;
    while (a < b && isWs(sql.charCodeAt(a))) a++;
    while (b > a && (isWs(sql.charCodeAt(b - 1)) || (sql[b - 1] === ';' && mask?.[b - 1] !== 0))) b--;
    return { from: a, to: b, text: sql.slice(a, b) };
  };
  if (hasMysqlDelimiter(sql, mode)) {
    const from = sql.search(/\S/);
    return { from, to: sql.trimEnd().length, text: sql.trim() };
  }
  const all = segments(sql, mode);
  const stmts = all.filter((s) => !blank(s.from, s.to));
  if (stmts.length <= 1) return stmts[0] ? span(stmts[0].from, stmts[0].to) : null;
  const c = Math.max(0, Math.min(cursor, sql.length));
  const hit = all.find((s) => c >= s.from && c < s.to) ?? all[all.length - 1];
  const prev = stmts.filter((s) => s.to <= hit.from).pop();
  const lineStart = sql.lastIndexOf('\n', c - 1) + 1;
  const lineEnd = sql.indexOf('\n', c) < 0 ? sql.length : sql.indexOf('\n', c);
  if (mask && prev) {
    const gap = sql.slice(hit.from, c);
    const sameLine = !/\n/.test(gap.replace(/./gs, (ch, i: number) => (mask[hit.from + i] ? ch : ' ')));
    if (sameLine && blank(hit.from, c) && blank(c, lineEnd)) return span(prev.from, prev.to);
    if (!blank(hit.from, hit.to) && blank(hit.from, c) && !/\S/.test(sql.slice(lineStart, lineEnd))) return null;
  }
  if (blank(hit.from, hit.to)) {
    const before = stmts.filter((s) => s.from <= c).pop() ?? stmts[0];
    return span(before.from, before.to);
  }
  return span(hit.from, hit.to);
}

/** Offsets of the statement ⌘↵ would run, for the editor's quiet mark; null
 *  when there is none or it spans more than 500 lines (marking costs per line). */
export function runMarkRange(sql: string, cursor: number, mode: SplitMode = 'sql'): { from: number; to: number } | null {
  const r = mode === 'line' ? null : statementRangeAtCursor(sql, cursor, mode);
  if (!r) return null;
  let lines = 0;
  for (let i = sql.indexOf('\n', r.from); i >= 0 && i < r.to && lines <= 500; i = sql.indexOf('\n', i + 1)) lines++;
  return lines > 500 ? null : { from: r.from, to: r.to };
}

/** The text of {@link statementRangeAtCursor} — `''` when there is none. */
export function statementAtCursor(sql: string, cursor: number, mode: SplitMode = 'sql'): string {
  return statementRangeAtCursor(sql, cursor, mode)?.text ?? '';
}

// `:name`, `{name}` and `{{name}}` at code positions. `:name` skips `::` casts
// via a preceding-char check (no lookbehind, for older Safari). `VAR_BRACE`
// also matches the INNER `{name}` of a `{{name}}` (one char in), so the
// mustache form is matched first and those inner hits are skipped.
const VAR_COLON = /:([A-Za-z_]\w*)/g;
const VAR_BRACE = /\{([A-Za-z_]\w*)\}/g;
const VAR_MUSTACHE = /\{\{([A-Za-z_]\w*)\}\}/g;

interface VarMatch {
  name: string;
  start: number;
  end: number;
}

function matchVars(sql: string, mode: SplitMode = 'sql'): VarMatch[] {
  const mask = codeMask(sql, mode);
  const out: VarMatch[] = [];
  let m: RegExpExecArray | null;
  VAR_COLON.lastIndex = 0;
  while ((m = VAR_COLON.exec(sql))) {
    // Only a STANDALONE `:name` is a variable. Skip when preceded by a word char,
    // ':' or '}', so Postgres `::casts` and redis keys (`user:123`,
    // `user:profile`, `{tag}:field`) are never mistaken for variables; nor
    // after a closing quote (compact JSON `{"active":true}`) or `[` (`arr[:n]`).
    const prev = m.index > 0 ? sql[m.index - 1] : '';
    if (/[A-Za-z0-9_:}"'`[]/.test(prev)) continue;
    if (mask[m.index]) out.push({ name: m[1], start: m.index, end: m.index + m[0].length });
  }
  // `{name}` / `{{name}}` variables don't apply to redis (line mode): `{...}`
  // there is a Cluster hash-tag (`{user}:1`), NOT a variable — never treat it
  // as one. Mustache first, so each match spans the FULL `{{name}}` (the
  // right-to-left substitution then removes both brace pairs); a `{name}` hit
  // whose preceding char is `{` is that same placeholder's inner span — skip it.
  if (mode !== 'line') {
    VAR_MUSTACHE.lastIndex = 0;
    while ((m = VAR_MUSTACHE.exec(sql))) {
      if (mask[m.index]) out.push({ name: m[1], start: m.index, end: m.index + m[0].length });
    }
    VAR_BRACE.lastIndex = 0;
    while ((m = VAR_BRACE.exec(sql))) {
      if (m.index > 0 && sql[m.index - 1] === '{') continue;
      if (mask[m.index]) out.push({ name: m[1], start: m.index, end: m.index + m[0].length });
    }
  }
  return out;
}

/** Unique variable names referenced in `sql` (`:name` / `{name}` / `{{name}}`),
 *  in first-seen order. */
export function extractVars(sql: string, mode: SplitMode = 'sql'): string[] {
  const seen = new Set<string>();
  for (const v of matchVars(sql, mode).sort((a, b) => a.start - b.start)) seen.add(v.name);
  return [...seen];
}

/**
 * Replace `:name` / `{name}` / `{{name}}` tokens (code positions only) with the
 * supplied values (raw textual substitution — the caller controls quoting).
 * Tokens with no entry in `values` are left as-is. Replaces right-to-left to
 * keep offsets valid.
 */
export function substituteVars(
  sql: string,
  values: Record<string, string>,
  mode: SplitMode = 'sql',
): string {
  const reps = matchVars(sql, mode)
    .filter((v) => v.name in values)
    .sort((a, b) => b.start - a.start);
  let out = sql;
  for (const r of reps) out = out.slice(0, r.start) + values[r.name] + out.slice(r.end);
  return out;
}

// ── Variable typing + rendering ─────────────────────────────────────────────
// Each query variable has a value plus a TYPE (default `string` → quoted) and an
// `escape` flag. This turns the user's plain input (e.g. `JDBC_USER_NAME`) into a
// correct SQL literal (`'JDBC_USER_NAME'`) instead of a bare identifier.

export type VarType = 'string' | 'number' | 'raw';

export interface VarSpec {
  value: string;
  type: VarType;
  /** Escape special chars inside a string literal (doubled `'` for SQL, `\` for redis). */
  escape: boolean;
  /** Not a variable: leave the token in the query as written (no prompt). */
  skip?: boolean;
}

export function defaultVarSpec(value = ''): VarSpec {
  return { value, type: 'string', escape: true };
}

/**
 * Escape the inner text of a single-quoted SQL string literal. `'` is doubled
 * always; `\` is doubled too when the dialect treats it as an escape character
 * (MySQL in its default modes, ClickHouse — matching `codeMask` above). Without
 * the backslash pass a value ending in `\` swallows the closing quote and the
 * emitted statement corrupts (or worse, splices the rest of the value as SQL).
 */
export function escapeSqlString(s: string, backslashEscapes = true): string {
  return escapeSqlText(s, backslashEscapes);
}

/**
 * Render a variable as a literal for substitution:
 * - `number` → the value verbatim (unquoted),
 * - `raw`    → exactly as typed (no quoting/escaping — for expressions/lists),
 * - `string` → a quoted literal (`'…'` for SQL, `"…"` for redis), with embedded
 *   quotes escaped when `escape` is on.
 */
export function renderVar(spec: VarSpec, mode: SplitMode = 'sql'): string {
  if (spec.type === 'number') return spec.value.trim();
  if (spec.type === 'raw') return spec.value;
  const quote = mode === 'line' ? '"' : "'";
  let inner = spec.value;
  if (spec.escape) {
    // Postgres standard strings keep `\` literal — doubling it would change
    // the value (`C:\tmp` → `C:\\tmp`); MySQL / ClickHouse need it doubled.
    inner = mode === 'line' ? inner.replace(/(["\\])/g, '\\$1') : escapeSqlString(inner, mode !== 'pg');
  }
  return `${quote}${inner}${quote}`;
}

/**
 * True when a Mongo statement is a mongosh SCRIPT — real JavaScript
 * (variable/function declarations, control flow, `getSiblingDB`, `print`)
 * rather than the single `db.<coll>.<method>(...)` / JSON-command surface the
 * explorer parses natively. MUST mirror `looks_like_mongosh_script` in
 * `crates/otto-dbviewer/src/types.rs` — the daemon uses the same detection to
 * route the run through the real `mongosh` CLI (and to classify it as a
 * write), and the editor uses this to show the script notice + the
 * mongosh-availability check before the user runs anything.
 */
export function looksLikeMongoshScript(statement: string): boolean {
  const keywords = new Set([
    'const', 'let', 'var', 'function', 'async', 'class', 'if', 'for', 'while',
    'do', 'switch', 'try', 'throw', 'return', 'break', 'continue', 'debugger',
  ]);
  const stripPrefixComments = (text: string, state: { block: boolean }): string => {
    for (;;) {
      text = text.trimStart();
      if (state.block) {
        const end = text.indexOf('*/');
        if (end < 0) return '';
        text = text.slice(end + 2);
        state.block = false;
      } else if (text.startsWith('/*')) {
        text = text.slice(2);
        state.block = true;
      } else if (text.startsWith('//')) return '';
      else return text;
    }
  };
  const state = { block: false };
  for (const raw of statement.split('\n')) {
    const line = stripPrefixComments(raw, state);
    const keyword = /^[A-Za-z0-9_$]*/.exec(line)![0];
    const tail = stripPrefixComments(line.slice(keyword.length), { block: false });
    // Reserved words are valid unquoted document keys, not script openers.
    if (
      (!tail.startsWith(':') && keywords.has(keyword)) ||
      (keyword === 'print' && tail.startsWith('(')) ||
      line.startsWith('db.getSiblingDB(') || line.startsWith('process.env')
    ) return true;
  }
  return false;
}

/**
 * A bounded one-line preview of a (possibly huge) statement for list rows and
 * tooltips: the first `max` chars with whitespace runs collapsed. History and
 * saved-query rows used to render the FULL text — a 150 KB pasted script became
 * one non-wrapping 150 KB text run (and `title`) per row, laid out on every
 * sidebar reflow.
 */
export function stmtPreview(statement: string, max = 300): string {
  const head = statement.length > max + 64 ? statement.slice(0, max + 64) : statement;
  const flat = head.replace(/\s+/g, ' ').trim();
  return flat.length > max || head.length < statement.length ? `${flat.slice(0, max)}…` : flat;
}

/** Whether a statement — or any statement of a script ("Run all") —
 *  changes the schema (CREATE / ALTER / DROP / RENAME / TRUNCATE, after
 *  -- / # / block comments): the workbench re-reads the cached schema tree
 *  after one runs. A false positive (a ";" inside a string) costs one re-read. */
export function isDdl(sql: string): boolean {
  // Comments are stripped first: one pattern that also skipped them in place
  // backtracked exponentially on a long run of block comments.
  const bare = sql.replace(/\/\*[\s\S]*?\*\/|--[^\n]*|#[^\n]*/g, ' ');
  return /(?:^|;)\s*(?:create|alter|drop|rename|truncate)\b/i.test(bare);
}
