// Pure response classification, JSONPath evaluation, and plain-text substring
// search helpers for ResponseViewer.svelte. Framework-free so unit tests can
// exercise it directly.

/** Auto pretty-print / JSON-parse ceiling (1 MB). Above this threshold, JSON
 *  starts raw and offers an explicit non-blocking "Format large JSON" action. */
export const PRETTY_SIZE_LIMIT = 1024 * 1024;

export function isJsonResponse(ct: string | null, body: string): boolean {
  if (ct && /\bjson\b/i.test(ct)) return true;
  const t = body.trim();
  return (t.startsWith('{') && t.endsWith('}')) || (t.startsWith('[') && t.endsWith(']'));
}

export function respExt(ct: string | null, body: string): string {
  const c = (ct ?? '').toLowerCase();
  const t = body.trim();
  if (c.includes('json') || t.startsWith('{') || t.startsWith('[')) return 'json';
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
 *  XML, HTML, plain text). Returns matching lines (or context snippets for huge
 *  single-line minified payloads) plus exact match/line counts. */
export function filterTextMatches(text: string, rawQuery: string): TextSearchResult {
  const query = rawQuery.trim();
  if (!query) return { matchCount: 0, lineCount: 0, output: text };
  const needle = query.toLowerCase();
  const lower = text.toLowerCase();

  // Count total occurrences quickly via indexOf.
  let matchCount = 0;
  let pos = 0;
  while (pos <= lower.length) {
    const hit = lower.indexOf(needle, pos);
    if (hit < 0) break;
    matchCount++;
    pos = hit + needle.length;
  }

  if (matchCount === 0) {
    return { matchCount: 0, lineCount: 0, output: `// No matches for "${query}"` };
  }

  // Huge single-line minified payload: return bounded context snippets instead
  // of dumping a 1 MB single line.
  if (!text.includes('\n') && text.length > 2000) {
    const snippets: string[] = [];
    let scan = 0;
    while (snippets.length < SINGLE_LINE_SNIPPET_MAX) {
      const hit = lower.indexOf(needle, scan);
      if (hit < 0) break;
      const start = Math.max(0, hit - SNIPPET_RADIUS);
      const end = Math.min(text.length, hit + needle.length + SNIPPET_RADIUS);
      const prefix = start > 0 ? '…' : '';
      const suffix = end < text.length ? '…' : '';
      snippets.push(`${prefix}${text.slice(start, end)}${suffix}`);
      scan = hit + needle.length;
    }
    if (matchCount > snippets.length) {
      snippets.push(`// …and ${matchCount - snippets.length} more matches`);
    }
    return { matchCount, lineCount: 1, output: snippets.join('\n') };
  }

  const lines = text.split('\n');
  const out: string[] = [];
  let lineCount = 0;
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].toLowerCase().includes(needle)) {
      lineCount++;
      if (out.length < MAX_MATCH_LINES) out.push(lines[i]);
    }
  }
  if (lineCount > MAX_MATCH_LINES) {
    out.push(`// …and ${lineCount - MAX_MATCH_LINES} more matching lines`);
  }
  return { matchCount, lineCount, output: out.join('\n') };
}
