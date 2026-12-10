// One log line → styled spans (design §4.3 "Always applied"): ANSI SGR
// colours rendered (mapped onto the semantic tokens, so light and dark both
// read), other escape sequences dropped, a carriage-return overwrite kept as
// its last frame, and http(s) URLs split out as links. Pure; rendered with
// {#each}, never {@html}.

export type AnsiColor = 'black' | 'red' | 'green' | 'yellow' | 'blue' | 'magenta' | 'cyan' | 'white';

export interface Span {
  text: string;
  /** Inside a search match. */
  mark?: boolean;
  /** Space-separated classes: `fg-red`, `bg-red`, `b`, `dim`, `i`, `u`. */
  cls?: string;
  href?: string;
}

const NAMES: AnsiColor[] = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white'];
// SGR, then any other CSI, OSC (ends BEL or ST) and lone two-byte escapes.
const ESC = /\x1b\[([0-9;:]*)m|\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]/g;
const URL_RE = /https?:\/\/[^\s"'<>`{}|\\^]+/g;

/** The colour an RGB value reads as: its strongest channel(s), grey → white/black. */
function rgbName(r: number, g: number, b: number): AnsiColor {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  if (max - min < 40) return max > 128 ? 'white' : 'black';
  const on = (c: number) => (c >= max - 40 ? 1 : 0);
  return NAMES[on(r) | (on(g) << 1) | (on(b) << 2)];
}

function color256(n: number): AnsiColor {
  if (n < 16) return NAMES[n % 8];
  if (n >= 232) return n >= 244 ? 'white' : 'black';
  const i = n - 16;
  const lv = (v: number) => (v === 0 ? 0 : 55 + v * 40);
  return rgbName(lv(Math.floor(i / 36)), lv(Math.floor(i / 6) % 6), lv(i % 6));
}

interface Sgr {
  fg?: AnsiColor;
  bg?: AnsiColor;
  b?: boolean;
  dim?: boolean;
  i?: boolean;
  u?: boolean;
}

function applySgr(s: Sgr, params: string): Sgr {
  const p = params === '' ? [0] : params.split(/[;:]/).map((x) => Number(x) || 0);
  const out = { ...s };
  for (let k = 0; k < p.length; k++) {
    const c = p[k];
    if (c === 0) {
      for (const key of Object.keys(out) as (keyof Sgr)[]) delete out[key];
    } else if (c === 1) out.b = true;
    else if (c === 2) out.dim = true;
    else if (c === 3) out.i = true;
    else if (c === 4) out.u = true;
    else if (c === 22) out.b = out.dim = undefined;
    else if (c === 23) out.i = undefined;
    else if (c === 24) out.u = undefined;
    else if ((c >= 30 && c <= 37) || (c >= 90 && c <= 97)) out.fg = NAMES[c % 10];
    else if ((c >= 40 && c <= 47) || (c >= 100 && c <= 107)) out.bg = NAMES[c % 10];
    else if (c === 39) out.fg = undefined;
    else if (c === 49) out.bg = undefined;
    else if (c === 38 || c === 48) {
      let col: AnsiColor | undefined;
      if (p[k + 1] === 5) {
        col = color256(p[k + 2] ?? 0);
        k += 2;
      } else if (p[k + 1] === 2) {
        col = rgbName(p[k + 2] ?? 0, p[k + 3] ?? 0, p[k + 4] ?? 0);
        k += 4;
      }
      if (c === 38) out.fg = col;
      else out.bg = col;
    }
  }
  return out;
}

function classes(s: Sgr): string | undefined {
  const c: string[] = [];
  if (s.fg) c.push(`fg-${s.fg}`);
  if (s.bg) c.push(`bg-${s.bg}`);
  if (s.b) c.push('b');
  if (s.dim) c.push('dim');
  if (s.i) c.push('i');
  if (s.u) c.push('u');
  return c.length ? c.join(' ') : undefined;
}

/** Split one span's text on URLs (a trailing `.`, `,`, `)` … stays text). */
function linkify(text: string, cls: string | undefined, out: Span[]): void {
  let at = 0;
  for (const m of text.matchAll(URL_RE)) {
    const href = m[0].replace(/[.,;:!?)\]'"]+$/, '');
    if (m.index > at) out.push({ text: text.slice(at, m.index), cls });
    out.push({ text: href, cls, href });
    at = m.index + href.length;
  }
  if (at < text.length) out.push({ text: text.slice(at), cls });
}

/** The visible frame of a line a progress bar rewrote with `\r`. */
export function lastFrame(line: string): string {
  const t = line.endsWith('\r') ? line.slice(0, -1) : line;
  const i = t.lastIndexOf('\r');
  return i < 0 ? t : t.slice(i + 1);
}

/** Remove every escape sequence (search, copy, plain-text views). */
export function stripAnsi(line: string): string {
  return line.replace(ESC, '');
}

// GitHub Actions' markers at a line's start: the daemon keeps them in the text
// (Find, Raw and Download show the log as GitHub wrote it); a row shows a word.
const GH = /^(?:##\[(group|endgroup|error|warning|notice|debug|command)\]|\[(command)\])/;
const GH_LABEL: Record<string, Span | null> = {
  error: { text: 'Error: ', cls: 'fg-red b' },
  warning: { text: 'Warning: ', cls: 'fg-yellow b' },
  notice: { text: 'Notice: ', cls: 'fg-blue b' },
  debug: { text: 'Debug: ', cls: 'dim' },
  command: { text: '$ ', cls: 'dim' },
  group: { text: '▸ ', cls: 'dim' },
  endgroup: null,
};

export function lineSpans(line: string): Span[] {
  const text = lastFrame(line);
  const gh = GH.exec(text);
  if (gh) {
    const label = GH_LABEL[gh[1] ?? gh[2]];
    return label ? [label, ...lineSpans(text.slice(gh[0].length))] : [];
  }
  const out: Span[] = [];
  if (!text.includes('\x1b')) {
    linkify(text, undefined, out);
    return out;
  }
  let sgr: Sgr = {};
  let at = 0;
  for (const m of text.matchAll(ESC)) {
    if (m.index > at) linkify(text.slice(at, m.index), classes(sgr), out);
    if (m[1] !== undefined) sgr = applySgr(sgr, m[1]);
    at = m.index + m[0].length;
  }
  if (at < text.length) linkify(text.slice(at), classes(sgr), out);
  return out;
}

/** Split spans so each occurrence of `q` is its own span with `mark` (search highlight). */
export function markSpans(spans: Span[], q: string, matchCase: boolean): Span[] {
  if (!q) return spans;
  const full = spans.map((s) => s.text).join('');
  const hay = matchCase ? full : full.toLowerCase();
  const needle = matchCase ? q : q.toLowerCase();
  const ranges: [number, number][] = [];
  for (let at = hay.indexOf(needle); at >= 0; at = hay.indexOf(needle, at + needle.length)) ranges.push([at, at + needle.length]);
  if (!ranges.length) return spans;
  const out: Span[] = [];
  let pos = 0;
  let r = 0;
  for (const s of spans) {
    const end = pos + s.text.length;
    let cur = pos;
    while (cur < end) {
      while (r < ranges.length && ranges[r][1] <= cur) r++;
      const inMark = r < ranges.length && ranges[r][0] <= cur;
      const stop = Math.min(end, inMark ? ranges[r][1] : r < ranges.length ? ranges[r][0] : end);
      out.push({ ...s, text: s.text.slice(cur - pos, stop - pos), ...(inMark ? { mark: true } : {}) });
      cur = stop;
    }
    pos = end;
  }
  return out;
}
