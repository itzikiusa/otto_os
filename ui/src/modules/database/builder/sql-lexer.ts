// The query builder's SQL lexer and token cursor, shared by the round-trip
// parser and openMode in sql-builder.ts. Pure; type-only imports.

import type { Dialect } from './model.ts';

/** `at`/`end`: the token's span in the source, so verbatim parts keep their exact text. */
export type Tok = (
  | { t: 'id'; v: string; quoted: boolean }
  | { t: 'str'; v: string }
  | { t: 'num'; v: string }
  | { t: 'op'; v: string }
  | { t: 'eof'; v: '' }
) & { at?: number; end?: number };

/** Comments are skipped, or kept as `--` op tokens when `keepComments` (openMode). */
export function tokenize(sql: string, dialect: Dialect, keepComments = false): Tok[] {
  const out: Tok[] = [];
  let i = 0;
  const n = sql.length;
  let start = 0;
  let mark = 0;
  const stamp = (): void => {
    for (; mark < out.length; mark++) Object.assign(out[mark], { at: start, end: i });
  };
  while (i < n) {
    stamp();
    start = i;
    const ch = sql[i];
    if (/\s/.test(ch)) {
      i++;
      continue;
    }
    if (ch === '-' && sql[i + 1] === '-') {
      while (i < n && sql[i] !== '\n') i++;
      if (keepComments) out.push({ t: 'op', v: '--' });
      continue;
    }
    if (ch === '/' && sql[i + 1] === '*') {
      const end = sql.indexOf('*/', i + 2);
      i = end < 0 ? n : end + 2;
      if (keepComments) out.push({ t: 'op', v: '--' });
      continue;
    }
    let closed = false;
    // MySQL reads "…" as a string (no ANSI_QUOTES); elsewhere it is a name.
    if (ch === "'" || (ch === '"' && dialect === 'mysql')) {
      let v = '';
      i++;
      while (i < n) {
        const c = sql[i];
        if (c === '\\' && dialect !== 'postgres') {
          const nx = sql[i + 1] ?? '';
          v += nx === '0' ? '\0' : nx === 'n' ? '\n' : nx === 't' ? '\t' : nx === 'r' ? '\r' : nx;
          i += 2;
          continue;
        }
        if (c === ch) {
          if (sql[i + 1] === ch) {
            v += ch;
            i += 2;
            continue;
          }
          i++;
          closed = true;
          break;
        }
        v += c;
        i++;
      }
      if (!closed) throw new Error('unterminated string');
      out.push({ t: 'str', v });
      continue;
    }
    if (ch === '`' || ch === '"') {
      let v = '';
      i++;
      while (i < n) {
        const c = sql[i];
        if (c === '\\' && dialect === 'clickhouse' && ch === '`') {
          v += sql[i + 1] ?? '';
          i += 2;
          continue;
        }
        if (c === ch) {
          if (sql[i + 1] === ch) {
            v += ch;
            i += 2;
            continue;
          }
          i++;
          closed = true;
          break;
        }
        v += c;
        i++;
      }
      if (!closed) throw new Error('unterminated quoted name');
      out.push({ t: 'id', v, quoted: true });
      continue;
    }
    const num = /^(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][-+]?\d+)?/.exec(sql.slice(i));
    if (num) {
      out.push({ t: 'num', v: num[0] });
      i += num[0].length;
      continue;
    }
    const word = /^[A-Za-z_][A-Za-z0-9_$]*/.exec(sql.slice(i));
    if (word) {
      out.push({ t: 'id', v: word[0], quoted: false });
      i += word[0].length;
      continue;
    }
    const op = /^(<>|!=|<=|>=|::|[=<>(),.*;+\-/%])/.exec(sql.slice(i));
    if (op) {
      out.push({ t: 'op', v: op[0] });
      i += op[0].length;
      continue;
    }
    throw new Error(`unexpected character “${ch}”`);
  }
  stamp();
  out.push({ t: 'eof', v: '', at: n, end: n });
  return out;
}

export class Parser {
  i = 0;
  toks: Tok[];
  dialect: Dialect;
  constructor(toks: Tok[], dialect: Dialect) {
    this.toks = toks;
    this.dialect = dialect;
  }
  peek(k = 0): Tok {
    return this.toks[Math.min(this.i + k, this.toks.length - 1)];
  }
  next(): Tok {
    const t = this.peek();
    this.i++;
    return t;
  }
  isKw(w: string, k = 0): boolean {
    const t = this.peek(k);
    return t.t === 'id' && !t.quoted && t.v.toLowerCase() === w;
  }
  eatKw(w: string): boolean {
    if (this.isKw(w)) {
      this.i++;
      return true;
    }
    return false;
  }
  expectKw(w: string): void {
    if (!this.eatKw(w)) throw new Error(`expected ${w.toUpperCase()}`);
  }
  isOp(v: string, k = 0): boolean {
    const t = this.peek(k);
    return t.t === 'op' && t.v === v;
  }
  eatOp(v: string): boolean {
    if (this.isOp(v)) {
      this.i++;
      return true;
    }
    return false;
  }
  expectOp(v: string): void {
    if (!this.eatOp(v)) throw new Error(`expected “${v}”`);
  }
  /** A name; unquoted ones fold to lower case on Postgres, as the server does. */
  ident(): string {
    const t = this.next();
    if (t.t !== 'id') throw new Error('expected a name');
    return fold(t, this.dialect);
  }
  /** `a`, `a.b`, `a.b.c` → the name parts. */
  dotted(): string[] {
    const parts = [this.ident()];
    while (this.isOp('.')) {
      this.i++;
      if (this.isOp('*')) {
        this.i++;
        parts.push('*');
        break;
      }
      parts.push(this.ident());
    }
    return parts;
  }
}

/** A name as the server reads it: unquoted ones fold to lower case on Postgres. */
export function fold(t: Tok, dialect: Dialect): string {
  return t.t === 'id' && !t.quoted && dialect === 'postgres' ? t.v.toLowerCase() : t.v;
}
