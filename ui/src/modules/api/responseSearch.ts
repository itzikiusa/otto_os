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

/** Hard ceilings on pretty-printed output size and nesting depth so deeply
 *  nested responses (e.g. `[[[...]]]`) cannot trigger quadratic indentation
 *  allocations in the webview. */
export const MAX_PRETTY_DEPTH = 64;
export const MAX_PRETTY_OUTPUT_CHARS = 2 * 1024 * 1024;

/** Re-indent valid JSON text while preserving numeric tokens verbatim, enforcing
 *  nesting-depth and output-byte budgets so pathological nesting falls back to
 *  raw text instead of quadratic space growth. */
export function safeReindentJson(
  raw: string,
  maxDepth = MAX_PRETTY_DEPTH,
  maxOutputChars = MAX_PRETTY_OUTPUT_CHARS,
): { text: string; fellBack: boolean } {
  if (raw.length > maxOutputChars) return { text: raw, fellBack: true };
  const parts: string[] = [];
  let outLen = 0;
  let depth = 0;
  let inStr = false;
  let esc = false;
  const push = (s: string): boolean => {
    outLen += s.length;
    if (outLen > maxOutputChars) return false;
    parts.push(s);
    return true;
  };
  for (let i = 0; i < raw.length; i++) {
    const c = raw[i];
    if (inStr) {
      if (!push(c)) return { text: raw, fellBack: true };
      if (esc) esc = false;
      else if (c === '\\') esc = true;
      else if (c === '"') inStr = false;
      continue;
    }
    if (c === ' ' || c === '\t' || c === '\r' || c === '\n') continue;
    if (c === '"') {
      inStr = true;
      if (!push(c)) return { text: raw, fellBack: true };
      continue;
    }
    if (c === '{' || c === '[') {
      let j = i + 1;
      while (j < raw.length && (raw[j] === ' ' || raw[j] === '\t' || raw[j] === '\r' || raw[j] === '\n')) j++;
      if ((c === '{' && raw[j] === '}') || (c === '[' && raw[j] === ']')) {
        if (!push(c + raw[j])) return { text: raw, fellBack: true };
        i = j;
        continue;
      }
      depth++;
      if (depth > maxDepth) return { text: raw, fellBack: true };
      if (!push(`${c}\n${'  '.repeat(depth)}`)) return { text: raw, fellBack: true };
      continue;
    }
    if (c === '}' || c === ']') {
      depth = Math.max(0, depth - 1);
      if (!push(`\n${'  '.repeat(depth)}${c}`)) return { text: raw, fellBack: true };
      continue;
    }
    if (c === ',') {
      if (!push(`,\n${'  '.repeat(depth)}`)) return { text: raw, fellBack: true };
      continue;
    }
    if (c === ':') {
      if (!push(': ')) return { text: raw, fellBack: true };
      continue;
    }
    if (!push(c)) return { text: raw, fellBack: true };
  }
  return { text: parts.join(''), fellBack: false };
}

/** Lightweight, zero-dependency XML/HTML indenter for response preview (U33),
 *  bounded by nesting depth and total output bytes to prevent quadratic blowup. */
export function prettyXmlOrHtml(
  raw: string,
  maxDepth = MAX_PRETTY_DEPTH,
  maxOutputChars = MAX_PRETTY_OUTPUT_CHARS,
): string {
  if (raw.length > PRETTY_SIZE_LIMIT || raw.length > maxOutputChars) return raw;
  const tokens = raw
    .replace(/>\s+</g, '><')
    .split(/(<[^>]+>)/g)
    .filter((t) => t.length > 0);
  const out: string[] = [];
  let outLen = 0;
  let depth = 0;
  const VOID_HTML = /^<(?:area|base|br|col|embed|hr|img|input|link|meta|param|source|track|wbr)\b/i;
  const pushLine = (line: string): boolean => {
    outLen += line.length + 1;
    if (outLen > maxOutputChars) return false;
    out.push(line);
    return true;
  };
  for (let i = 0; i < tokens.length; i++) {
    const tok = tokens[i];
    if (tok.startsWith('</')) {
      depth = Math.max(0, depth - 1);
      if (!pushLine(`${'  '.repeat(Math.min(depth, maxDepth))}${tok}`)) return raw;
    } else if (tok.startsWith('<?') || tok.startsWith('<!') || tok.endsWith('/>') || VOID_HTML.test(tok)) {
      if (!pushLine(`${'  '.repeat(Math.min(depth, maxDepth))}${tok}`)) return raw;
    } else if (tok.startsWith('<')) {
      // Keep inline `<tag>short text</tag>` on one line when possible.
      const next = tokens[i + 1];
      const close = tokens[i + 2];
      if (next && !next.startsWith('<') && close?.startsWith('</') && next.length < 120 && !next.includes('\n')) {
        if (!pushLine(`${'  '.repeat(Math.min(depth, maxDepth))}${tok}${next}${close}`)) return raw;
        i += 2;
      } else {
        if (!pushLine(`${'  '.repeat(Math.min(depth, maxDepth))}${tok}`)) return raw;
        depth++;
        if (depth > maxDepth) return raw;
      }
    } else {
      const text = tok.trim();
      if (text && !pushLine(`${'  '.repeat(Math.min(depth, maxDepth))}${text}`)) return raw;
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
  const clean = b64.replace(/\s+/g, '').replace(/-/g, '+').replace(/_/g, '/');
  const padded = clean.length % 4 === 0 ? clean : clean + '='.repeat(4 - (clean.length % 4));
  let bin = '';
  try {
    bin = atob(padded);
  } catch {
    return new Blob([], { type: ct || 'application/octet-stream' });
  }
  const arr = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
  return new Blob([arr], { type: ct || 'application/octet-stream' });
}

/** Parse the complete expression before traversal. Otherwise an early missing
 *  field hides a malformed suffix. Only bracket indices may select array rows. */
export function parseResponsePath(path: string): (string | number)[] {
  const p = path.trim();
  const parts: (string | number)[] = [];
  let i = p.startsWith('$') ? 1 : 0;
  function invalid(reason: string): never {
    throw new SyntaxError(`Invalid JSONPath at character ${i + 1}. ${reason}`);
  }
  function skipSpaces(): void {
    while (i < p.length && /\s/.test(p[i])) i++;
  }
  while (i < p.length) {
    if (p[i] !== '[') {
      if (p[i] === '.') i++;
      else if (i !== 0) invalid('Use a dot or brackets before the next field.');
      const start = i;
      while (i < p.length && /[\w$-]/.test(p[i])) i++;
      if (start === i) invalid('Use a field name or quote the key in brackets, like $["a.b"].');
      parts.push(p.slice(start, i));
      continue;
    }

    i++;
    skipSpaces();
    const quote = p[i];
    if (quote === '"' || quote === "'") {
      i++;
      let key = '';
      while (i < p.length && p[i] !== quote) {
        if (p.charCodeAt(i) < 32) invalid('Escape control characters in keys.');
        if (p[i] !== '\\') {
          key += p[i++];
          continue;
        }
        i++;
        if (i >= p.length) invalid('Close the quoted key.');
        const escaped = p[i];
        if (escaped === '"' || escaped === "'" || escaped === '\\' || escaped === '/') {
          key += escaped;
        } else if (escaped === 'u') {
          const hex = p.slice(i + 1, i + 5);
          if (!/^[0-9a-f]{4}$/i.test(hex)) invalid('Use four hexadecimal digits after a Unicode escape.');
          key += String.fromCharCode(parseInt(hex, 16));
          i += 4;
        } else {
          const index = 'bfnrt'.indexOf(escaped);
          if (index < 0) invalid('Invalid escape in the quoted key.');
          key += '\b\f\n\r\t'[index];
        }
        i++;
      }
      if (i >= p.length) invalid('Close the quoted key.');
      i++;
      parts.push(key);
    } else {
      const start = i;
      while (i < p.length && /\d/.test(p[i])) i++;
      if (start === i) invalid('Use a non-negative array index or a quoted key in brackets.');
      if (i - start > 1 && p[start] === '0') invalid('Remove leading zeros from the array index.');
      const index = Number(p.slice(start, i));
      if (!Number.isSafeInteger(index)) invalid('Array index is too large.');
      parts.push(index);
    }
    skipSpaces();
    if (p[i] !== ']') invalid('Close the bracket after one key or index.');
    i++;
  }
  return parts;
}

export function responseValue(root: unknown, parts: readonly (string | number)[]): unknown {
  let cur = root;
  for (const key of parts) {
    if (cur === null || typeof cur !== 'object' || Array.isArray(cur) !== (typeof key === 'number')
        || !Object.prototype.hasOwnProperty.call(cur, key)) return undefined;
    cur = (cur as Record<string | number, unknown>)[key];
  }
  return cur;
}

export function evalJsonPath(root: unknown, path: string): unknown {
  return responseValue(root, parseResponsePath(path));
}

export function searchJsonPath(root: unknown, path: string): { output: string; badge: string } {
  try {
    const value = evalJsonPath(root, path);
    if (value === undefined) return { output: `// Nothing at ${path}`, badge: 'No match' };
    return { output: safeReindentJson(JSON.stringify(value)).text, badge: 'JSONPath' };
  } catch (error) {
    if (error instanceof SyntaxError) return { output: `// ${error.message}`, badge: 'Invalid path' };
    return { output: '// This result is too deeply nested. Select a smaller branch.', badge: 'Too deep' };
  }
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
