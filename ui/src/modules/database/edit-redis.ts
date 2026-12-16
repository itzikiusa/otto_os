// Redis edit adapter: a result produced by ONE read command (`GET` / `HGET` /
// `HGETALL` / `LRANGE` / `SMEMBERS` / `ZRANGE`) is editable through the same
// review flow as SQL/Mongo — each change becomes one Redis command per line
// (`HSET k f "v"`, `LSET k 3 "v"`, `ZADD k 1.5 "m"`, `HDEL k f`, …) that the
// driver runs line by line. The Redis key is the row identity: the driver
// returns no column for it, so `EditTarget.db` carries the SOURCE COMMAND LINE
// (the adapter has no other channel back to the statement) and `table` the key.
//
// Result shapes (the driver speaks RESP2): every reply is a single `value`
// column — `GET`/`HGET` one row; `LRANGE`/`SMEMBERS`/`ZRANGE` one row per
// element; `HGETALL` and `ZRANGE … WITHSCORES` a FLAT alternating list
// (field, value, field, value, …). A RESP3 `HGETALL` map arrives as `key` /
// `value` columns — handled as well. Values are always emitted double-quoted
// (the driver's `split_args` rules: `\"` and `\\` escapes inside quotes) so an
// edit reads unmistakably in the review; keys / fields are quoted only when
// they need it.
import { plural } from '../../lib/plural';
import { cellStr, SET_EMPTY, SET_NULL } from './results-format';
import type { DiffLine, EditAdapter, EditCtx, RowPatch } from './edit-types';

export type RedisReadCmd = 'GET' | 'HGETALL' | 'HGET' | 'LRANGE' | 'SMEMBERS' | 'ZRANGE';

export interface RedisTarget {
  cmd: RedisReadCmd;
  key: string;
  /** `HGET key field`. */
  field?: string;
  /** `ZRANGE … WITHSCORES` — rows alternate member / score. */
  withScores?: boolean;
  /** `LRANGE key start stop` — row i is list index `start + i` (editable only
   *  when non-negative: a negative start can't be mapped without `LLEN`). */
  start?: number;
}

/** How the rows of a recognised command are laid out (see the header). */
type Layout =
  | 'single' // GET / HGET: one `value` row
  | 'kv' // HGETALL (RESP3): `key` + `value` columns
  | 'pairs' // HGETALL / ZRANGE WITHSCORES (RESP2): flat field,value,… rows
  | 'list' // LRANGE: one element per row, index = start + row
  | 'members'; // SMEMBERS / ZRANGE: one member per row — delete only

/** Mirror the daemon's try_split_args. A key may be written as a quoted
 *  token or as escaped bytes. Never edit a lossy decoding of a binary key. */
export function splitArgs(line: string): string[] {
  const args: string[] = [];
  const escapes = new Map([['n', '\n'], ['r', '\r'], ['t', '\t'], ['b', '\b'], ['a', '\x07']]);
  let cur = '', quote = '';
  let hasToken = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (quote && c === quote) {
      if (i + 1 < line.length && !/\p{White_Space}/u.test(line[i + 1])) return [];
      quote = '';
    } else if (quote === '"' && c === '\\') {
      const n = line[++i];
      if (n === 'x' && /^[\da-f]{2}$/i.test(line.slice(i + 1, i + 3))) {
        // A UTF-8 scalar can span several consecutive hex escapes.
        let bytes = '%' + line.slice(i + 1, i + 3);
        i += 2;
        while (/^\\x[\da-f]{2}$/i.test(line.slice(i + 1, i + 5))) {
          bytes += '%' + line.slice(i + 3, i + 5);
          i += 4;
        }
        try { cur += decodeURIComponent(bytes); } catch { return []; }
      } else cur += escapes.get(n) ?? n;
    } else if (quote === "'" && c === '\\' && line[i + 1] === "'") {
      cur += line[++i];
    } else if (!quote && (c === '"' || c === "'")) {
      quote = c;
      hasToken = true;
    } else if (!quote && /\p{White_Space}/u.test(c)) {
      if (hasToken) args.push(cur);
      cur = '';
      hasToken = false;
    } else {
      cur += c;
      hasToken = true;
    }
  }
  if (quote) return [];
  if (hasToken) args.push(cur);
  return args;
}

/** A key / field / member token: bare when the splitter would read it back
 *  unchanged (no whitespace, quotes — the daemon also opens a span on `'` —
 *  or backslashes, non-empty), else quoted. */
export function redisQuote(s: string): string {
  return s !== '' && !/[\s\p{White_Space}"'\\]/u.test(s) ? s : redisString(s);
}
/** A value token: ALWAYS `"…"` with `\` and `"` escaped. */
export function redisString(s: string): string {
  return `"${s.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`;
}

/** Whether a token can ride a one-line command at all. The driver splits a
 *  statement on line breaks BEFORE it tokenizes, so a `\n` inside a quoted
 *  token still ends the command — and whatever follows runs as the NEXT command
 *  (a set member `x\nFLUSHALL` deleted via `SREM` would flush the keyspace). A
 *  lone `\r` is stripped / read as whitespace. Every builder below refuses such
 *  a key / field / member / value with a `#` note instead of emitting it. */
export function redisLineSafe(s: string): boolean {
  return !/[\r\n]/.test(s);
}

/** The command that starts a new key of `type` (C-294): prepared in a tab
 *  for review, never run here. Null for a key that can't ride one line. */
export function newKeyCommand(type: 'string' | 'hash' | 'list' | 'set' | 'zset', key: string): string | null {
  if (!key || !redisLineSafe(key)) return null;
  const k = redisQuote(key);
  return { string: `SET ${k} "value" NX`, hash: `HSETNX ${k} "field" "value"`, list: `RPUSH ${k} "value"`, set: `SADD ${k} "member"`, zset: `ZADD ${k} NX 0 "member"` }[type];
}

/** Parse a statement into the read command its rows came from. Null unless the
 *  statement is exactly ONE non-comment line naming a supported command with
 *  the argument count that command takes. */
export function redisTarget(statement: string): RedisTarget | null {
  const lines = statement
    .split('\n')
    .map((l) => l.trim())
    .filter((l) => l && !l.startsWith('#'));
  if (lines.length !== 1) return null;
  const args = splitArgs(lines[0]);
  const cmd = (args[0] ?? '').toUpperCase();
  const key = args[1];
  if (!key || !args.every(redisLineSafe)) return null;
  switch (cmd) {
    case 'GET':
    case 'HGETALL':
    case 'SMEMBERS':
      return args.length === 2 ? { cmd, key } : null;
    case 'HGET':
      return args.length === 3 ? { cmd, key, field: args[2] } : null;
    case 'LRANGE': {
      if (args.length !== 4 || !/^-?\d+$/.test(args[2])) return null;
      return { cmd, key, start: Number(args[2]) };
    }
    case 'ZRANGE': {
      if (args.length < 4) return null;
      const withScores = args.slice(4).some((a) => a.toUpperCase() === 'WITHSCORES');
      return { cmd, key, withScores };
    }
    default:
      return null;
  }
}

/** The layout the result columns imply for the command, or null when the
 *  shape isn't the one the command produces (a re-run of a different
 *  statement into the same tab, a `(nil)` message, …). */
function layoutOf(t: RedisTarget, columns: string[]): Layout | null {
  const single = columns.length === 1 && columns[0] === 'value';
  switch (t.cmd) {
    case 'GET':
    case 'HGET':
      return single ? 'single' : null;
    case 'HGETALL':
      if (columns.length === 2 && columns[0] === 'key' && columns[1] === 'value') return 'kv';
      return single ? 'pairs' : null;
    case 'LRANGE':
      return single ? 'list' : null;
    case 'SMEMBERS':
      return single ? 'members' : null;
    case 'ZRANGE':
      return single ? (t.withScores ? 'pairs' : 'members') : null;
  }
}

/** Recover the parsed command + layout from an adapter ctx (`target.db` holds
 *  the source line — see the header). */
function resolve(ctx: EditCtx): { t: RedisTarget; layout: Layout } | null {
  if (ctx.columns.some((c) => c.binary)) return null; // base64 previews are not Redis names
  const t = ctx.target.db ? redisTarget(ctx.target.db) : null;
  if (!t) return null;
  const layout = layoutOf(t, ctx.columns.map((c) => c.name));
  return layout ? { t, layout } : null;
}

/** Text of a cell (`null` → empty — Redis has no null). */
function text(v: unknown): string {
  return v === null || v === undefined ? '' : cellStr(v);
}
/** The draft typed for a cell: the Set-NULL / Set-empty sentinels both mean
 *  the empty string here. */
function draft(raw: string): string {
  return raw === SET_NULL || raw === SET_EMPTY ? '' : raw;
}
/** `ZADD` needs a numeric score (`inf` / `-inf` allowed). */
function isScore(s: string): boolean {
  return /^[+-]?(\d+(\.\d+)?([eE][+-]?\d+)?|inf)$/i.test(s.trim());
}
/** A `#` line the driver skips — surfaces an unrepresentable edit in the
 *  review instead of silently dropping it. */
function note(rowIdx: number, why: string): string {
  return `# row ${rowIdx + 1}: ${why} — skipped`;
}

/** The commands that apply ONE edited cell (`colIdx`, new text `after`) of a
 *  row, plus its diff line. `verbs` collects the command names for the title.
 *  `pending` is the rows with this batch's edits applied: a rename re-sets the
 *  value being saved with it, and a value edit lands on the field's new name. */
function cellCommands(
  r: { t: RedisTarget; layout: Layout },
  ctx: EditCtx,
  pending: unknown[][],
  rowIdx: number,
  colIdx: number,
  after: string,
  verbs: Set<string>,
): { stmts: string[]; diff: DiffLine } {
  const { t, layout } = r;
  const key = redisQuote(t.key);
  const rows = ctx.liveRows;
  const before = text(rows[rowIdx]?.[colIdx]);
  const line = (path: string, op: DiffLine['op'] = 'cell'): DiffLine => ({ row: rowIdx, path, op, before, after });
  if (!redisLineSafe(after)) {
    return { stmts: [note(rowIdx, 'the value contains a line break, which a one-line Redis command cannot carry')], diff: line('value') };
  }
  const add = (s: string): string => {
    verbs.add(s.split(' ')[0]);
    return s;
  };
  switch (layout) {
    case 'single':
      return t.cmd === 'GET'
        ? { stmts: [add(`SET ${key} ${redisString(after)} KEEPTTL`)], diff: line('value') }
        : { stmts: [add(`HSET ${key} ${redisQuote(t.field ?? '')} ${redisString(after)}`)], diff: line(t.field ?? 'value') };
    case 'kv': {
      const field = text(pending[rowIdx]?.[0]);
      if (colIdx === 0) {
        // Renaming a field: no HRENAME in Redis — set the new, then drop the old.
        if (before === after) return { stmts: [], diff: line(before, 'rename') };
        const value = text(pending[rowIdx]?.[1]);
        return {
          stmts: [add(`HSET ${key} ${redisQuote(after)} ${redisString(value)}`), add(`HDEL ${key} ${redisQuote(before)}`)],
          diff: line(before, 'rename'),
        };
      }
      return { stmts: [add(`HSET ${key} ${redisQuote(field)} ${redisString(after)}`)], diff: line(field) };
    }
    case 'list': {
      const index = (t.start ?? 0) + rowIdx;
      return { stmts: [add(`LSET ${key} ${index} ${redisString(after)}`)], diff: line(`[${index}]`) };
    }
    case 'pairs': {
      const hash = t.cmd === 'HGETALL';
      if (rowIdx % 2 === 1) {
        // A value / score row — its field / member is the row above.
        const name = text(pending[rowIdx - 1]?.[0]);
        if (hash) return { stmts: [add(`HSET ${key} ${redisQuote(name)} ${redisString(after)}`)], diff: line(name) };
        if (!isScore(after)) return { stmts: [note(rowIdx, `"${after}" is not a numeric score`)], diff: line(name) };
        // XX CH: update only a member that still exists (one popped meanwhile is not re-created) and reply 1 / 0 (C-287).
        return { stmts: [add(`ZADD ${key} XX CH ${after.trim()} ${redisQuote(name)}`)], diff: line(name) };
      }
      // A field / member row — a rename: remove the old name, re-add with the
      // value / score from the row below (absent only when the row cap cut the
      // reply between the two — never write an empty value in that case).
      if (pending[rowIdx + 1] === undefined) {
        return { stmts: [note(rowIdx, 'its value was not loaded (the result is capped)')], diff: line(before, 'rename') };
      }
      if (before === after) return { stmts: [], diff: line(before, 'rename') };
      const value = text(pending[rowIdx + 1][0]);
      return {
        stmts: hash
          ? [add(`HSET ${key} ${redisQuote(after)} ${redisString(value)}`), add(`HDEL ${key} ${redisQuote(before)}`)]
          : [add(`ZADD ${key} ${value || 0} ${redisQuote(after)}`), add(`ZREM ${key} ${redisQuote(before)}`)],
        diff: line(before, 'rename'),
      };
    }
    case 'members':
      // Unreachable through the UI: `value` is the identity column there.
      return { stmts: [note(rowIdx, 'set members are not editable in place (delete + re-add)')], diff: line('value') };
  }
}

/** Members / fields the selected rows name (a value row in the flat layout
 *  selects its field's row), deduplicated in selection order. */
function namesOf(layout: Layout, rows: unknown[][], idxs: number[]): string[] {
  const out: string[] = [];
  for (const i of idxs) {
    const name = layout === 'pairs' ? text(rows[i % 2 === 0 ? i : i - 1]?.[0]) : text(rows[i]?.[0]);
    if (!out.includes(name)) out.push(name);
  }
  return out;
}

/** Move occupants before their dependents (a → b, b → c must start with b).
 *  Never use a skipped rename's destination for its companion value edit.
 *  A cycle cannot be expressed by these commands without overwriting data. */
function planRenames(
  r: { t: RedisTarget; layout: Layout }, ctx: EditCtx, pending: unknown[][],
  edits: { rowIdx: number; patch: RowPatch }[],
): { order: typeof edits; blocked: Map<number, string> } {
  const blocked = new Map<number, string>();
  if (r.layout !== 'pairs' && r.layout !== 'kv') return { order: edits, blocked };
  const step = r.layout === 'pairs' ? 2 : 1;
  const occupied = new Set<string>();
  const moves = new Map<number, string>();
  const wants = new Map<string, number>();
  for (let i = 0; i < pending.length; i += step) {
    const old = text(ctx.liveRows[i][0]), name = text(pending[i][0]);
    occupied.add(old);
    if (old === name) continue;
    moves.set(i, name);
    const collision = wants.get(name);
    if (collision !== undefined) {
      blocked.set(i, 'another rename has the same destination');
      blocked.set(collision, 'another rename has the same destination');
    }
    wants.set(name, i);
    const valueRow = pending[i + step - 1];
    const value = text(valueRow?.[step === 2 ? 0 : 1]);
    if (!valueRow) blocked.set(i, 'its value was not loaded (the result is capped)');
    else if (![old, name, value].every(redisLineSafe)) blocked.set(i, 'a field, member or value contains a line break');
    else if (r.t.cmd === 'ZRANGE' && !isScore(value)) blocked.set(i, 'the score is not numeric');
  }
  const ready: number[] = [];
  for (const [i, name] of moves) if (!occupied.has(name) && !blocked.has(i)) ready.push(i);
  const rank = new Map<number, number>();
  for (const i of ready) {
    rank.set(i, rank.size);
    const next = wants.get(text(ctx.liveRows[i][0]));
    if (next !== undefined && !blocked.has(next)) ready.push(next);
  }
  for (const [i, name] of moves) {
    if (!rank.has(i) && !blocked.has(i)) blocked.set(i, `"${name}" already exists; renaming onto it would overwrite it`);
  }
  const position = (i: number) => rank.get(i - i % step) ?? rank.size;
  const order = [...edits].sort((a, b) => position(a.rowIdx) - position(b.rowIdx) || a.rowIdx - b.rowIdx);
  return { order, blocked };
}

export const redisAdapter: EditAdapter = {
  target(statement, columns) {
    const t = redisTarget(statement);
    if (!t) {
      return { target: null, reason: 'Editing needs a single GET / HGET / HGETALL / LRANGE / SMEMBERS / ZRANGE command.' };
    }
    if (t.cmd === 'LRANGE' && (t.start ?? -1) < 0) {
      return { target: null, reason: 'Editing a list needs an LRANGE with a non-negative start index.' };
    }
    const layout = layoutOf(t, columns);
    if (!layout) return { target: null, reason: 'The result shape does not match the command, so rows cannot be targeted.' };
    // `db` = the source command line (re-parsed by the builders); `pkCols`
    // names the identity: `key` (the field column of a RESP3 hash; absent —
    // i.e. every cell editable — in the flat layouts) or, for plain member
    // lists, the only column, which makes them delete-only.
    return {
      target: { db: statement.trim(), table: t.key, pkCols: layout === 'members' ? ['value'] : ['key'] },
      reason: null,
    };
  },

  /** One command per edited cell (a rename is two), all in one batch. */
  buildUpdate(rows, ctx) {
    const r = resolve(ctx);
    if (!r) return null;
    const stmts: string[] = [];
    const stmtRows: number[] = [];
    const diff: DiffLine[] = [];
    const verbs = new Set<string>();
    const pending = [...ctx.liveRows];
    for (const { rowIdx, patch } of rows) {
      if (!pending[rowIdx]) continue;
      pending[rowIdx] = [...pending[rowIdx]];
      for (const [ci, raw] of patch.cells) pending[rowIdx][ci] = draft(raw);
    }
    const { order, blocked } = planRenames(r, ctx, pending, rows);
    for (const { rowIdx, patch } of order) {
      const reason = blocked.get(r.layout === 'pairs' ? rowIdx - rowIdx % 2 : rowIdx);
      if (reason) {
        stmts.push(note(rowIdx, reason));
        continue;
      }
      for (const [ci, raw] of [...patch.cells.entries()].sort((a, b) => a[0] - b[0])) {
        const built = cellCommands(r, ctx, pending, rowIdx, ci, draft(raw), verbs);
        // The typed value is checked up front, but a rename / value-row edit
        // also re-emits the row's OTHER cell (a field name, a value) straight
        // from the data — one line-broken token there and the whole cell is
        // refused (never half of a HDEL + HSET pair).
        const safe = built.stmts.every(redisLineSafe);
        stmts.push(
          ...(safe
            ? built.stmts
            : [note(rowIdx, 'a field, member or value on this row contains a line break, which a one-line Redis command cannot carry')]),
        );
        // A `#` note is skipped by the driver — not a batch statement.
        if (safe) for (const s of built.stmts) if (!s.trimStart().startsWith('#')) stmtRows.push(rowIdx);
        diff.push(built.diff);
      }
    }
    if (stmts.length === 0) return null;
    const title = verbs.size > 0 ? `Review ${[...verbs].join(' + ')}` : 'Review Redis update';
    return { title, sql: stmts.join('\n'), diff, stmtRows };
  },

  buildDelete(idxs, ctx) {
    const r = resolve(ctx);
    if (!r || idxs.length === 0) return null;
    const { t, layout } = r;
    const key = redisQuote(t.key);
    const rows = ctx.liveRows;
    switch (layout) {
      case 'single':
        return t.cmd === 'GET'
          ? { title: 'Review DEL', sql: `DEL ${key}` }
          : { title: 'Review HDEL', sql: `HDEL ${key} ${redisQuote(t.field ?? '')}` };
      case 'kv':
      case 'pairs':
      case 'members': {
        // Field / member names come from DATA: one holding a line break would
        // end the command mid-token and run the rest as a new command — those
        // are left out (noted) and only the safe names are removed.
        const all = namesOf(layout, rows, idxs);
        const safe = all.filter(redisLineSafe);
        const skipped = all.length - safe.length;
        const skipNote =
          skipped > 0
            ? `# ${plural(skipped, 'selected name')} with a line break cannot be sent as a one-line Redis command — skipped`
            : '';
        const verb = t.cmd === 'HGETALL' ? 'HDEL' : t.cmd === 'SMEMBERS' ? 'SREM' : 'ZREM';
        const noun = t.cmd === 'HGETALL' ? 'field' : 'member';
        const sql = [skipNote, safe.length > 0 ? `${verb} ${key} ${safe.map(redisQuote).join(' ')}` : ''].filter(Boolean).join('\n');
        return { title: `Review ${verb} (${plural(safe.length, noun)})`, sql };
      }
      case 'list':
        // Redis has no delete-by-index in this line-by-line execution flow.
        // A sentinel + LREM can remove unrelated values (including outside
        // the loaded LRANGE) and can leave partial writes on failure. Refuse
        // deletion entirely; exact-index LSET edits remain available.
        return null;
    }
  },

  /** No INSERT equivalent: keys are written by the read command's write twin. */
  buildInsert() {
    return null;
  },
  buildDuplicate() {
    return null;
  },

  /** "Insert from JSON" on a hash: every entry becomes `HSET key field "value"`. */
  buildInsertDoc(doc, ctx) {
    const r = resolve(ctx);
    if (!r || r.t.cmd !== 'HGETALL') return null;
    const key = redisQuote(r.t.key);
    const entries = Object.entries(doc).map(([f, v]) => [f, typeof v === 'string' ? v : text(v)] as const);
    // All or nothing: a line-broken field or value would split its HSET in
    // two (a partial write, or a second command taken from the data), so the
    // whole document is refused with a note naming the offending fields.
    const bad = entries.filter(([f, v]) => !redisLineSafe(f) || !redisLineSafe(v)).map(([f]) => JSON.stringify(f));
    if (bad.length > 0) {
      return `# ${bad.join(', ').replace(/[\r\n]/g, ' ')}: a line break cannot be sent in a one-line Redis command — nothing inserted`;
    }
    const lines = entries.map(([f, v]) => `HSET ${key} ${redisQuote(f)} ${redisString(v)}`);
    return lines.length > 0 ? lines.join('\n') : null;
  },

  /** Whole-record save (Vertical / JSON pencil): every changed column of the
   *  row goes through the same per-cell builder as an inline edit. */
  buildReplace(rowIdx, doc, ctx) {
    const cells = new Map<number, string>();
    ctx.columns.forEach((c, ci) => {
      const next = doc[c.name];
      const after = next === null || next === undefined ? '' : typeof next === 'string' ? next : text(next);
      if (after !== text(ctx.liveRows[rowIdx]?.[ci])) cells.set(ci, after);
    });
    if (cells.size === 0) return null;
    const patch: RowPatch = { cells, set: new Map(), unset: new Set(), rename: new Map() };
    return redisAdapter.buildUpdate([{ rowIdx, patch }], ctx);
  },
};
