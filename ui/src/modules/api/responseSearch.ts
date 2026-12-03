// Pure response classification, JSONPath evaluation, and plain-text substring
// search helpers for ResponseViewer.svelte. Framework-free so unit tests can
// exercise it directly.

/** Auto pretty-print / JSON-parse ceiling (1 MB). Above this threshold, JSON
 *  starts raw and offers an explicit non-blocking "Format large JSON" action. */
export const PRETTY_SIZE_LIMIT = 1024 * 1024;

/** Return the first and last non-whitespace characters without allocating a
 *  trimmed copy of a potentially 1 MB response string. */
function trimmedEnds(s: string): [string, string] {
  let i = 0;
  let j = s.length - 1;
  while (i <= j && s.charCodeAt(i) <= 32) i++;
  if (i > j) return ['', ''];
  while (j >= i && s.charCodeAt(j) <= 32) j--;
  return [s[i], s[j]];
}

export function isJsonResponse(ct: string | null, body: string): boolean {
  if (ct && /\bjson\b/i.test(ct)) return true;
  const [first, last] = trimmedEnds(body);
  return (first === '{' && last === '}') || (first === '[' && last === ']');
}

export function isXmlOrHtmlResponse(ct: string | null, body: string): boolean {
  const c = (ct ?? '').toLowerCase();
  if (c.includes('xml') || c.includes('html')) return true;
  const [first, last] = trimmedEnds(body);
  return first === '<' && last === '>';
}

/** Lightweight, zero-dependency XML/HTML indenter for response preview (U33). */
export function prettyXmlOrHtml(raw: string): string {
  if (raw.length > PRETTY_SIZE_LIMIT) return raw;
  const tokens = raw
    .replace(/>\s+</g, '><')
    .split(/(<[^>]+>)/g)
    .filter((t) => t.length > 0);
  const out: string[] = [];
  let depth = 0;
  const VOID_HTML = /^<(?:area|base|br|col|embed|hr|img|input|link|meta|param|source|track|wbr)\b/i;
  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i];
    if (tok.startsWith('</')) {
      depth = Math.max(0, depth - 1);
      out.push(`${'  '.repeat(depth)}${tok}`);
    } else if (tok.startsWith('<?') || tok.startsWith('<!') || tok.endsWith('/>') || VOID_HTML.test(tok)) {
      out.push(`${'  '.repeat(depth)}${tok}`);
    } else if (tok.startsWith('<')) {
      // Keep inline `<tag>short text</tag>` on one line when possible.
      const next = tokens[i + 1];
      const close = tokens[i + 2];
      if (next && !next.startsWith('<') && close?.startsWith('</') && next.length < 120 && !next.includes('\n')) {
        out.push(`${'  '.repeat(depth)}${tok}${next}${close}`);
        i += 2;
      } else {
        out.push(`${'  '.repeat(depth)}${tok}`);
        depth++;
      }
    } else {
      const text = tok.trim();
      if (text) out.push(`${'  '.repeat(depth)}${text}`);
    }
  }
  return out.join('\n');
}

export function respExt(ct: string | null, body: string): string {
  const c = (ct ?? '').toLowerCase();
  const [first] = trimmedEnds(body);
  if (c.includes('json') || first === '{' || first === '[') return 'json';
  if (c.includes('html')) return 'html';
  if (c.includes('xml')) return 'xml';
  if (c.includes('javascript')) return 'js';
  if (c.includes('css')) return 'css';
  return 'txt';
}

export function extForContentType(ct: string | null): string {
  if (!ct) return 'bin';
  const c = ct.toLowerCase();
  for (const [needle, ext] of [
    ['json', 'json'], ['html', 'html'], ['xml', 'xml'], ['png', 'png'],
    ['jpeg', 'jpg'], ['jpg', 'jpg'], ['gif', 'gif'], ['webp', 'webp'],
    ['svg', 'svg'], ['pdf', 'pdf'], ['csv', 'csv'], ['javascript', 'js'],
    ['zip', 'zip'], ['octet-stream', 'bin'], ['text/', 'txt'],
  ] as const) {
    if (c.includes(needle)) return ext;
  }
  return 'bin';
}

export function base64ToBlob(b64: string, ct: string): Blob {
  const bin = atob(b64);
  const arr = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
  return new Blob([arr], { type: ct || 'application/octet-stream' });
}

export function evalJsonPath(root: unknown, path: string): unknown {
  let p = path.trim();
  if (p === '' || p === '$') return root;
  p = p.replace(/^\$\.?/, '');
  const tokens = p.match(/[^.[\]'"]+/g) ?? [];
  let cur: unknown = root;
  for (const t of tokens) {
    if (cur == null || typeof cur !== 'object') return undefined;
    const key = /^\d+$/.test(t) ? Number(t) : t;
    cur = (cur as Record<string | number, unknown>)[key];
  }
  return cur;
}

/** True when `query` looks like a JSONPath expression (`$` or `$.foo` or `$[0]`). */
export function isJsonPathQuery(query: string): boolean {
  const q = query.trim();
  return q === '$' || q.startsWith('$.') || q.startsWith('$[');
}

export interface TextSearchResult {
  matchCount: number;
  lineCount: number;
  output: string;
}

const MAX_MATCH_LINES = 1500;
const SINGLE_LINE_SNIPPET_MAX = 200;
const SNIPPET_RADIUS = 80;

/** Case-insensitive plain-text substring filter over any text response (JSON,
 *  XML, HTML, plain text). Single-pass scan over `lower` without `split('\n')`
 *  or double `.toLowerCase()`. */
export function filterTextMatches(text: string, rawQuery: string): TextSearchResult {
  const query = rawQuery.trim();
  if (!query) return { matchCount: 0, lineCount: 0, output: text };
  const needle = query.toLowerCase();
  const lower = text.toLowerCase();

  const firstHit = lower.indexOf(needle);
  if (firstHit < 0) {
    return { matchCount: 0, lineCount: 0, output: `// No matches for "${query}"` };
  }

  // Huge single-line minified payload: return bounded context snippets instead
  // of dumping a 1 MB single line.
  const firstNl = text.indexOf('\n');
  if (firstNl < 0 && text.length > 2000) {
    const snippets: string[] = [];
    let matchCount = 0;
    let scan = firstHit;
    while (scan >= 0) {
      matchCount++;
      if (snippets.length < SINGLE_LINE_SNIPPET_MAX) {
        const start = Math.max(0, scan - SNIPPET_RADIUS);
        const end = Math.min(text.length, scan + needle.length + SNIPPET_RADIUS);
        const prefix = start > 0 ? '…' : '';
        const suffix = end < text.length ? '…' : '';
        snippets.push(`${prefix}${text.slice(start, end)}${suffix}`);
      }
      scan = lower.indexOf(needle, scan + needle.length);
    }
    if (matchCount > snippets.length) {
      snippets.push(`// …and ${matchCount - snippets.length} more matches`);
    }
    return { matchCount, lineCount: 1, output: snippets.join('\n') };
  }

  // Single-pass scan over hits in `lower`: resolve each hit's line boundaries
  // directly by index instead of allocating `text.split('\n')` + per-line toLowerCase().
  const out: string[] = [];
  let matchCount = 0;
  let lineCount = 0;
  let lastLineStart = -1;
  let scan = firstHit;
  while (scan >= 0) {
    matchCount++;
    const lineStart = lower.lastIndexOf('\n', scan) + 1;
    if (lineStart !== lastLineStart) {
      lastLineStart = lineStart;
      lineCount++;
      if (out.length < MAX_MATCH_LINES) {
        const lineEnd = text.indexOf('\n', scan);
        out.push(lineEnd < 0 ? text.slice(lineStart) : text.slice(lineStart, lineEnd));
      }
    }
    scan = lower.indexOf(needle, scan + needle.length);
  }
  if (lineCount > MAX_MATCH_LINES) {
    out.push(`// …and ${lineCount - MAX_MATCH_LINES} more matching lines`);
  }
  return { matchCount, lineCount, output: out.join('\n') };
}
