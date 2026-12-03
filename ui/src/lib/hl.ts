// highlight.js helpers for the diff viewer: language from file extension,
// per-line highlight with escaped fallback. hljs itself is loaded lazily so
// it stays out of the main bundle; lines render escaped until it arrives.

import { escapeHtml } from './html.ts';

type Hljs = typeof import('highlight.js/lib/common').default;

let hljs: Hljs | null = null;
let loading: Promise<void> | null = null;
let langAliasMap: Map<string, string> | null = null;

function buildLangAliasMap(h: Hljs): Map<string, string> {
  const map = new Map<string, string>();
  for (const id of h.listLanguages()) {
    const lower = id.toLowerCase();
    map.set(lower, id);
    const def = h.getLanguage(id);
    if (def?.aliases) {
      for (const alias of def.aliases) {
        map.set(alias.toLowerCase(), id);
      }
    }
  }
  return map;
}

/** Kick off the lazy hljs load; resolves when highlighting is available. */
export function ensureHljs(): Promise<void> {
  if (hljs) return Promise.resolve();
  loading ??= import('highlight.js/lib/common').then((m) => {
    hljs = m.default;
    langAliasMap = buildLangAliasMap(hljs);
  });
  return loading;
}

const extMap: Record<string, string> = {
  rs: 'rust',
  ts: 'typescript',
  tsx: 'typescript',
  js: 'javascript',
  jsx: 'javascript',
  svelte: 'xml',
  html: 'xml',
  vue: 'xml',
  css: 'css',
  scss: 'scss',
  json: 'json',
  md: 'markdown',
  py: 'python',
  go: 'go',
  java: 'java',
  kt: 'kotlin',
  swift: 'swift',
  c: 'c',
  h: 'c',
  cpp: 'cpp',
  hpp: 'cpp',
  cs: 'csharp',
  rb: 'ruby',
  php: 'php',
  sh: 'bash',
  bash: 'bash',
  zsh: 'bash',
  yml: 'yaml',
  yaml: 'yaml',
  toml: 'ini',
  sql: 'sql',
  xml: 'xml',
  // Chat / preview extras (all inside highlight.js/lib/common).
  mjs: 'javascript',
  cjs: 'javascript',
  mts: 'typescript',
  cts: 'typescript',
  jsonc: 'json',
  json5: 'json',
  htm: 'xml',
  svg: 'xml',
  plist: 'xml',
  less: 'less',
  mdx: 'markdown',
  markdown: 'markdown',
  pyi: 'python',
  kts: 'kotlin',
  cc: 'cpp',
  cxx: 'cpp',
  hh: 'cpp',
  m: 'objectivec',
  mm: 'objectivec',
  lua: 'lua',
  pl: 'perl',
  pm: 'perl',
  r: 'r',
  graphql: 'graphql',
  gql: 'graphql',
  ini: 'ini',
  cfg: 'ini',
  conf: 'ini',
  properties: 'ini',
  mk: 'makefile',
  diff: 'diff',
  patch: 'diff',
  fish: 'bash',
  env: 'bash',
  vb: 'vbnet',
  wat: 'wasm',
};

/** Files known by NAME rather than extension. */
const nameMap: Record<string, string> = {
  makefile: 'makefile',
  gnumakefile: 'makefile',
  '.bashrc': 'bash',
  '.zshrc': 'bash',
  '.profile': 'bash',
  '.env': 'bash',
  'cargo.lock': 'ini',
  '.gitconfig': 'ini',
  '.editorconfig': 'ini',
};

export function langFromPath(path: string): string | null {
  const name = (path.split('/').pop() ?? '').toLowerCase();
  const ext = name.includes('.') ? (name.split('.').pop() ?? '') : '';
  const lang = nameMap[name] ?? extMap[ext];
  if (!lang) return null;
  if (hljs && !hljs.getLanguage(lang)) return null;
  return lang;
}

// The shared escaper (lib/html.ts) — re-exported because diff highlighting
// and older callers import it from here.
export { escapeHtml };

// Memoized highlight results. Diff lines are re-rendered on every reactive
// flush (view-mode toggle, hljs arrival, comment updates, scrolling a windowed
// diff back over rows it already showed), and large PRs repeat many identical
// lines (imports, braces, blank context) — without a cache each flush re-runs
// the tokenizer over every visible line and stalls the main thread. Bounded so
// a huge PR can't hold the whole diff in memory. LRU (a Map re-inserted on hit
// keeps insertion order = recency): the old clear-all-when-full turned the
// second pass over a >20k-unique-line diff into 100 % misses.
const hlCache = new Map<string, string>();
const HL_CACHE_MAX = 10_000;
const HL_CACHE_MAX_CHARS = 2_000_000;
/** Lines longer than this (e.g. minified bundles/JSON) are escaped without tokenizing. */
export const HL_LINE_MAX = 2_000;
let hlCacheChars = 0;

function cacheGet(key: string): string | undefined {
  const hit = hlCache.get(key);
  if (hit !== undefined) {
    hlCache.delete(key);
    hlCache.set(key, hit);
  }
  return hit;
}

function cachePut(key: string, html: string): void {
  const cost = key.length + html.length;
  if (cost > HL_CACHE_MAX_CHARS / 4) return;
  const prev = hlCache.get(key);
  if (prev !== undefined) {
    hlCacheChars -= key.length + prev.length;
    hlCache.delete(key);
  }
  hlCache.set(key, html);
  hlCacheChars += cost;
  while (hlCache.size > HL_CACHE_MAX || (hlCache.size > 1 && hlCacheChars > HL_CACHE_MAX_CHARS)) {
    const oldest = hlCache.keys().next().value;
    if (oldest === undefined) break;
    const oldVal = hlCache.get(oldest);
    if (oldVal !== undefined) hlCacheChars = Math.max(0, hlCacheChars - (oldest.length + oldVal.length));
    hlCache.delete(oldest);
  }
}

/** Languages tried by [`autoLang`] — the ones agents actually print
 *  (file dumps, command output, JSON/YAML). Kept short: hljs auto-detection
 *  costs one tokenizer pass PER candidate. */
const AUTO_SUBSET = ['typescript', 'javascript', 'rust', 'go', 'python', 'json', 'bash', 'xml', 'css', 'yaml', 'sql', 'java', 'markdown'];
/** Auto-detection only runs on outputs up to this size (the tokenizer is
 *  linear but a 64 KB dump × 13 candidates stalls the main thread). */
export const AUTO_MAX_BYTES = 24 * 1024;

/** Best-guess language of a text block, or null when hljs is not loaded, the
 *  block is too big, or nothing scores convincingly (plain command output). */
export function autoLang(text: string): string | null {
  if (!hljs || !text || text.length > AUTO_MAX_BYTES) return null;
  try {
    const r = hljs.highlightAuto(text, AUTO_SUBSET);
    // `relevance` is hljs's own confidence; below ~8 it is guessing at prose.
    return r.language && r.relevance >= 8 ? r.language : null;
  } catch {
    return null;
  }
}

/** Highlight a whole block; returns trusted HTML (escaped on fallback). Not
 *  memoized — callers derive it once per block, not per render. */
export function highlightBlock(text: string, lang: string | null): string {
  if (!lang || !hljs || !hljs.getLanguage(lang)) return escapeHtml(text);
  try {
    return hljs.highlight(text, { language: lang, ignoreIllegals: true }).value;
  } catch {
    return escapeHtml(text);
  }
}

/** Highlight a single line; returns trusted HTML (escaped on fallback or minified lines > HL_LINE_MAX). */
export function highlightLine(content: string, lang: string | null): string {
  if (!lang || !hljs || !hljs.getLanguage(lang) || content.length > HL_LINE_MAX) return escapeHtml(content);
  const key = `${lang} ${content}`;
  const hit = cacheGet(key);
  if (hit !== undefined) return hit;
  let out: string;
  try {
    out = hljs.highlight(content, { language: lang, ignoreIllegals: true }).value;
  } catch {
    out = escapeHtml(content);
  }
  cachePut(key, out);
  return out;
}

/** Cached highlight for a line WITHOUT tokenizing on a miss (`undefined`), so
 *  a windowed renderer can paint escaped text now and highlight later. */
export function peekHighlight(content: string, lang: string): string | undefined {
  return cacheGet(`${lang} ${content}`);
}

/** True once hljs is loaded and knows `lang` (i.e. `highlightLine` would
 *  actually tokenize rather than escape). */
export function canHighlight(lang: string | null): lang is string {
  return !!lang && !!hljs && !!hljs.getLanguage(lang);
}

// ---------------------------------------------------------------------------
// Whole-block highlighting split into lines (chat code blocks, file previews).
// Highlighting line by line loses multi-line context (block comments, template
// strings, heredocs) — an IDE tokenizes the whole file. hljs output is nested
// `<span class>`s and escaped text only, so the lines are cut at `\n` and every
// span open at the cut is closed on that line and re-opened on the next: each
// line is self-contained HTML (line numbers, wrapping and windowing hang off
// it) and the concatenation reads exactly like the block.
// ---------------------------------------------------------------------------

const TOKEN = /<span[^>]*>|<\/span>|\n|[^<\n]+/g;

/** Split highlighted HTML into self-contained per-line HTML. */
export function splitHighlighted(html: string): string[] {
  const lines: string[] = [];
  const open: string[] = [];
  let cur = '';
  for (const m of html.matchAll(TOKEN)) {
    const t = m[0];
    if (t === '\n') {
      lines.push(cur + '</span>'.repeat(open.length));
      cur = open.join('');
    } else if (t.startsWith('<span')) {
      open.push(t);
      cur += t;
    } else if (t === '</span>') {
      open.pop();
      cur += t;
    } else {
      cur += t;
    }
  }
  lines.push(cur + '</span>'.repeat(open.length));
  return lines;
}

// Recently highlighted blocks (a preview reopened, a code block re-rendered
// after hljs landed). Keyed by dual-32-bit hash + length + head/tail instead
// of duplicating 64 KB source strings as Map keys, bounded to 16 entries / 1M chars.
const blockCache = new Map<string, { lines: string[]; chars: number }>();
const BLOCK_CACHE_MAX = 16;
const BLOCK_CACHE_MAX_CHARS = 1_000_000;
let blockCacheChars = 0;
/** Blocks past this size are escaped, not tokenized (a 400 KB file preview
 *  would stall the main thread for ~0.5 s). */
export const HL_BLOCK_MAX = 256 * 1024;

function hasOversizedLine(text: string): boolean {
  let start = 0;
  while (start < text.length) {
    const nl = text.indexOf('\n', start);
    const end = nl < 0 ? text.length : nl;
    if (end - start > HL_LINE_MAX) return true;
    if (nl < 0) break;
    start = nl + 1;
  }
  return false;
}

function blockCacheKey(lang: string, text: string): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193);
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b);
  }
  const head = text.slice(0, 32);
  const tail = text.length > 32 ? text.slice(-32) : '';
  return `${lang}\0${text.length}\0${h1 >>> 0}\0${h2 >>> 0}\0${head}\0${tail}`;
}

/** Highlight `text` as ONE block and return its lines as trusted HTML
 *  (escaped when hljs is not loaded, the language is unknown, a minified line
 *  exceeds `HL_LINE_MAX`, or the block is over `HL_BLOCK_MAX`). */
export function highlightLines(text: string, lang: string | null): string[] {
  if (!lang || !hljs || !hljs.getLanguage(lang) || text.length > HL_BLOCK_MAX || hasOversizedLine(text)) {
    return text.split('\n').map(escapeHtml);
  }
  const key = blockCacheKey(lang, text);
  const hit = blockCache.get(key);
  if (hit) {
    blockCache.delete(key);
    blockCache.set(key, hit);
    return hit.lines;
  }
  let out: string[];
  try {
    out = splitHighlighted(hljs.highlight(text, { language: lang, ignoreIllegals: true }).value);
  } catch {
    out = text.split('\n').map(escapeHtml);
  }
  if (text.length <= 64 * 1024) {
    let chars = 0;
    for (let i = 0; i < out.length; i++) chars += out[i].length;
    if (chars <= BLOCK_CACHE_MAX_CHARS) {
      blockCache.set(key, { lines: out, chars });
      blockCacheChars += chars;
      while (blockCache.size > BLOCK_CACHE_MAX || (blockCache.size > 1 && blockCacheChars > BLOCK_CACHE_MAX_CHARS)) {
        const oldest = blockCache.keys().next().value;
        if (oldest === undefined) break;
        const dropped = blockCache.get(oldest);
        if (dropped) blockCacheChars = Math.max(0, blockCacheChars - dropped.chars);
        blockCache.delete(oldest);
      }
    }
  }
  return out;
}

/** hljs's registered id for a fence tag / alias ("ts" → "typescript"), or
 *  null when unknown (or hljs is not loaded yet). */
export function canonicalLang(tag: string | null | undefined): string | null {
  if (!tag || !hljs) return null;
  const t = tag.toLowerCase();
  langAliasMap ??= buildLangAliasMap(hljs);
  const hit = langAliasMap.get(t);
  if (hit !== undefined) return hit;
  // Fallback in case a language was dynamically registered after initial load.
  const lang = hljs.getLanguage(t);
  if (!lang) return null;
  const ids = hljs.listLanguages();
  const resolved = ids.includes(t) ? t : (ids.find((id) => hljs!.getLanguage(id) === lang) ?? null);
  if (resolved) langAliasMap.set(t, resolved);
  return resolved;
}
