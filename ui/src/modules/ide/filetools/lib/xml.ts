// A small, safe XML/HTML/SVG pretty-printer for the Workbench "Format" action.
//
// Tokenises tags / text / comments / CDATA / doctype / processing
// instructions, rebuilds the element tree and re-indents it. Guarantees:
// - attribute text is kept byte-for-byte (the open tag is copied verbatim);
// - <pre>/<script>/<style>/<textarea> (HTML) and CDATA bodies are verbatim;
// - an element whose content is short inline text stays on one line;
// - formatting the output again yields the same output (idempotent).
// XML mode is strict (mismatched / unclosed tags → an error with its line);
// HTML mode is tolerant (void elements, implicit closes, stray end tags).

export type MarkupMode = 'xml' | 'html';

export class MarkupError extends Error {
  line: number;
  col: number;
  constructor(message: string, line: number, col: number) {
    super(message);
    this.line = line;
    this.col = col;
  }
}

const VOID = new Set([
  'area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'param', 'source', 'track', 'wbr',
]);
const RAW = new Set(['pre', 'script', 'style', 'textarea']);
/** Block-level children force a multi-line layout even when short. */
const BLOCK = new Set([
  'html', 'head', 'body', 'div', 'section', 'article', 'header', 'footer', 'nav', 'main', 'aside', 'ul', 'ol',
  'li', 'table', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'th', 'p', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'form',
  'fieldset', 'dl', 'dt', 'dd', 'figure', 'blockquote', 'pre', 'script', 'style', 'title', 'meta', 'link', 'g',
  'svg', 'defs', 'select', 'option',
]);
const INLINE_MAX = 100;
const OPEN_TAG_RE = /<([A-Za-z_][\w:.-]*)/y;
const RAW_CLOSE_RE = new Map<string, RegExp>();
const MAX_RAW_CLOSE_CACHE = 32;

function getRawCloseRe(lname: string): RegExp {
  let re = RAW_CLOSE_RE.get(lname);
  if (!re) {
    if (RAW_CLOSE_RE.size >= MAX_RAW_CLOSE_CACHE) RAW_CLOSE_RE.clear();
    const esc = lname.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    re = new RegExp(`</${esc}\\s*>`, 'gi');
    RAW_CLOSE_RE.set(lname, re);
  }
  re.lastIndex = 0;
  return re;
}

type Node =
  | { kind: 'el'; name: string; open: string; close: string; children: Node[]; selfClose: boolean; raw?: string }
  | { kind: 'text'; text: string }
  | { kind: 'other'; text: string };

function lineCol(src: string, pos: number): { line: number; col: number } {
  let line = 1;
  let last = -1;
  for (let i = 0; i < pos && i < src.length; i++) {
    if (src[i] === '\n') {
      line++;
      last = i;
    }
  }
  return { line, col: pos - last };
}

/** Index just past the `>` closing a tag that starts at `i`, honouring quotes. */
function tagEnd(src: string, i: number): number {
  let q = '';
  for (let j = i + 1; j < src.length; j++) {
    const c = src[j];
    if (q) {
      if (c === q) q = '';
    } else if (c === '"' || c === "'") {
      q = c;
    } else if (c === '>') {
      return j + 1;
    }
  }
  return -1;
}

function parse(src: string, mode: MarkupMode): Node[] {
  const root: Node[] = [];
  const stack: { node: Extract<Node, { kind: 'el' }>; pos: number }[] = [];
  const cur = (): Node[] => (stack.length ? stack[stack.length - 1].node.children : root);
  const fail = (msg: string, pos: number): never => {
    const { line, col } = lineCol(src, pos);
    throw new MarkupError(`${msg} (line ${line}, col ${col})`, line, col);
  };
  const html = mode === 'html';
  let i = 0;
  const n = src.length;
  while (i < n) {
    if (src[i] !== '<') {
      const j = src.indexOf('<', i);
      const end = j < 0 ? n : j;
      cur().push({ kind: 'text', text: src.slice(i, end) });
      i = end;
      continue;
    }
    const pairs: [string, string][] = [
      ['<!--', '-->'],
      ['<![CDATA[', ']]>'],
      ['<?', '?>'],
    ];
    let handled = false;
    for (const [a, b] of pairs) {
      if (src.startsWith(a, i)) {
        const j = src.indexOf(b, i + a.length);
        if (j < 0) fail(`unterminated ${a}`, i);
        cur().push({ kind: 'other', text: src.slice(i, j + b.length) });
        i = j + b.length;
        handled = true;
        break;
      }
    }
    if (handled) continue;
    if (src.startsWith('<!', i)) {
      const e = tagEnd(src, i);
      if (e < 0) fail('unterminated declaration', i);
      cur().push({ kind: 'other', text: src.slice(i, e) });
      i = e;
      continue;
    }
    if (src.startsWith('</', i)) {
      const e = tagEnd(src, i);
      if (e < 0) fail('unterminated end tag', i);
      const name = src.slice(i + 2, e - 1).trim();
      const key = html ? name.toLowerCase() : name;
      let idx = -1;
      for (let k = stack.length - 1; k >= 0; k--) {
        const sName = stack[k].node.name;
        if ((html ? sName.toLowerCase() : sName) === key) {
          idx = k;
          break;
        }
      }
      if (idx < 0) {
        if (!html) fail(`unexpected </${name}>`, i);
        // Stray end tag in HTML: keep it, verbatim, where it was.
        cur().push({ kind: 'other', text: src.slice(i, e) });
      } else {
        if (!html && idx !== stack.length - 1) {
          fail(`expected </${stack[stack.length - 1].node.name}> but found </${name}>`, i);
        }
        while (stack.length > idx + 1) stack.pop();
        const top = stack.pop();
        if (top) top.node.close = src.slice(i, e);
      }
      i = e;
      continue;
    }
    OPEN_TAG_RE.lastIndex = i;
    const m = OPEN_TAG_RE.exec(src);
    if (!m) {
      // A lone `<` in text (tolerated in HTML, an error in XML).
      if (!html) fail("stray '<'", i);
      cur().push({ kind: 'text', text: '<' });
      i++;
      continue;
    }
    const e = tagEnd(src, i);
    if (e < 0) fail(`unterminated <${m[1]}>`, i);
    const open = src.slice(i, e);
    const name = m[1];
    const lname = name.toLowerCase();
    const selfClose = /\/\s*>$/.test(open) || (html && VOID.has(lname));
    const node: Extract<Node, { kind: 'el' }> = { kind: 'el', name, open, close: '', children: [], selfClose };
    cur().push(node);
    i = e;
    if (selfClose) continue;
    if (html && RAW.has(lname)) {
      const re = getRawCloseRe(lname);
      re.lastIndex = i;
      const mm = re.exec(src);
      if (!mm) {
        node.raw = src.slice(i);
        node.close = `</${name}>`;
        i = n;
      } else {
        node.raw = src.slice(i, mm.index);
        node.close = mm[0];
        i = mm.index + mm[0].length;
      }
      continue;
    }
    stack.push({ node, pos: i });
  }
  if (stack.length) {
    if (!html) fail(`unclosed <${stack[stack.length - 1].node.name}>`, n);
    for (const s of stack) s.node.close = `</${s.node.name}>`;
  }
  return root;
}

const NODE_INLINE_CAP = INLINE_MAX + 64;

/** Context-free one-line rendering of a node, or null when it can't/shouldn't be inline.
 *  Uses a fixed intrinsic cap (never a sibling-depleted ancestor budget) so `memo` is pure. */
function inline(node: Node, mode: MarkupMode, memo: WeakMap<Node, string | null>): string | null {
  if (memo.has(node)) return memo.get(node) ?? null;
  let res: string | null;
  if (node.kind === 'text') {
    // XML text is data: keep its inner spacing (a newline forces block layout).
    res = mode === 'xml' ? (node.text.includes('\n') && node.text.trim() ? null : node.text) : node.text.replace(/\s+/g, ' ');
  } else if (mode === 'xml') {
    // XML: only text / CDATA stays inline (any child element or comment → block).
    res = node.kind === 'other' && node.text.startsWith('<![CDATA[') && !node.text.includes('\n') ? node.text : null;
  } else if (node.kind === 'other') {
    res = node.text.includes('\n') ? null : node.text;
  } else if (BLOCK.has(node.name.toLowerCase()) || node.raw !== undefined || node.open.includes('\n')) {
    res = null;
  } else if (node.selfClose) {
    res = node.open;
  } else {
    let s = node.open;
    let remaining = NODE_INLINE_CAP - node.open.length - node.close.length;
    if (remaining < 0) {
      res = null;
    } else {
      let failed = false;
      for (const c of node.children) {
        const r = inline(c, mode, memo);
        if (r === null || r.length > remaining) {
          failed = true;
          break;
        }
        s += r;
        remaining -= r.length;
      }
      res = failed ? null : s + node.close;
    }
  }
  memo.set(node, res);
  return res;
}

function print(nodes: Node[], depth: number, unit: string, mode: MarkupMode, out: string[], memo: WeakMap<Node, string | null>): void {
  const pad = unit.repeat(depth);
  for (const node of nodes) {
    if (node.kind === 'text') {
      for (const line of node.text.split('\n')) {
        const t = line.trim();
        if (t) out.push(pad + (mode === 'xml' ? t : t.replace(/[ \t]+/g, ' ')));
      }
      continue;
    }
    if (node.kind === 'other') {
      out.push(pad + node.text);
      continue;
    }
    if (node.selfClose) {
      out.push(pad + node.open);
      continue;
    }
    if (node.raw !== undefined) {
      out.push(pad + node.open + node.raw + node.close);
      continue;
    }
    // Short content with no block children → one line.
    let body = '';
    let ok = true;
    const bodyBudget = INLINE_MAX - node.open.length - node.close.length;
    if (bodyBudget < 0) {
      ok = false;
    } else {
      for (const c of node.children) {
        const r = inline(c, mode, memo);
        if (r === null) {
          ok = false;
          break;
        }
        body += r;
        if (body.trimStart().length > bodyBudget + 64) {
          ok = false;
          break;
        }
      }
    }
    body = body.trim();
    if (ok && node.open.length + body.length + node.close.length <= INLINE_MAX) {
      out.push(pad + node.open + body + node.close);
      continue;
    }
    out.push(pad + node.open);
    print(node.children, depth + 1, unit, mode, out, memo);
    out.push(pad + node.close);
  }
}

/** Pretty-print markup. Throws `MarkupError` on invalid XML. */
export function formatMarkup(src: string, mode: MarkupMode, indent = 2): string {
  const tree = parse(src, mode);
  const out: string[] = [];
  print(tree, 0, ' '.repeat(indent), mode, out, new WeakMap());
  return out.join('\n');
}

/** Validate markup; null when well-formed (XML) / parseable (HTML). */
export function validateMarkup(src: string, mode: MarkupMode): MarkupError | null {
  try {
    parse(src, mode);
    return null;
  } catch (e) {
    if (e instanceof MarkupError) return e;
    throw e;
  }
}
