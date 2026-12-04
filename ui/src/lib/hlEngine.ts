// Lazy-loaded syntax highlighting engine (loaded together with
// `highlight.js/lib/common` on first `ensureHljs()` call so `hl.ts` stays tiny
// in entry/panel bundles). Extended grammars outside `common` load on demand
// through `./hlExtras.ts` only when actually requested.
import hljs from 'highlight.js/lib/common';
import { escapeHtml } from './html.ts';
import {
  AUTO_MAX_BYTES,
  HL_BLOCK_LINE_MAX,
  HL_BLOCK_MAX,
  HL_LINE_MAX,
  splitHighlighted,
} from './hl.ts';

const EXTRA_GRAMMARS = new Set([
  'dockerfile', 'protobuf', 'groovy', 'nginx', 'powershell', 'cmake', 'nix',
  'elixir', 'scala', 'dart', 'http', 'dos', 'awk', 'properties', 'gradle', 'handlebars',
]);

/** Fence tag aliases that highlight.js itself does not register (Map avoids
 *  Object.prototype collisions such as `constructor` or `toString`). */
const fenceAliasMap = new Map<string, string>([
  ['jsonc', 'json'], ['json5', 'json'], ['jsonl', 'json'], ['ndjson', 'json'],
  ['svelte', 'xml'], ['vue', 'xml'], ['svg', 'xml'],
  ['jsx', 'javascript'], ['tsx', 'typescript'], ['mts', 'typescript'],
  ['cts', 'typescript'], ['mjs', 'javascript'], ['cjs', 'javascript'],
  ['mdx', 'markdown'], ['toml', 'ini'], ['hcl', 'ini'], ['tf', 'ini'], ['terraform', 'ini'],
  ['dotenv', 'bash'], ['env', 'bash'], ['fish', 'bash'],
  ['jenkinsfile', 'groovy'], ['docker', 'dockerfile'], ['containerfile', 'dockerfile'],
  ['proto', 'protobuf'], ['pwsh', 'powershell'], ['ps1', 'powershell'],
  ['bat', 'dos'], ['cmd', 'dos'],
  ['mysql', 'sql'], ['pgsql', 'sql'], ['postgres', 'sql'], ['postgresql', 'sql'],
  ['sqlite', 'sql'], ['clickhouse', 'sql'], ['hbs', 'handlebars'],
]);

function buildLangAliasMap(): Map<string, string> {
  const map = new Map<string, string>();
  for (const id of hljs.listLanguages()) {
    map.set(id.toLowerCase(), id);
    const def = hljs.getLanguage(id);
    if (def?.aliases) {
      for (const alias of def.aliases) map.set(alias.toLowerCase(), id);
    }
  }
  return map;
}

let langAliasMap = buildLangAliasMap();
const extraLoading = new Map<string, Promise<boolean>>();

export function ensureExtraLanguage(
  tag: string | null | undefined,
  notify: () => void,
): Promise<boolean> {
  if (!tag) return Promise.resolve(false);
  const raw = tag.toLowerCase();
  const id = fenceAliasMap.get(raw) ?? raw;
  if (!EXTRA_GRAMMARS.has(id)) return Promise.resolve(false);
  if (hljs.getLanguage(id)) return Promise.resolve(true);
  const inflight = extraLoading.get(id);
  if (inflight) return inflight;
  const p = import('./hlExtras.ts')
    .then((m) => m.loadExtraGrammar(id))
    .then((fn) => {
      if (!fn) return false;
      if (!hljs.getLanguage(id)) {
        hljs.registerLanguage(id, fn);
        langAliasMap = buildLangAliasMap();
        notify();
      }
      return true;
    })
    .catch(() => {
      extraLoading.delete(id);
      return false;
    });
  extraLoading.set(id, p);
  return p;
}

const hlCache = new Map<string, string>();
const HL_CACHE_MAX = 10_000;
const HL_CACHE_MAX_CHARS = 2_000_000;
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

const AUTO_SUBSET = ['typescript', 'javascript', 'rust', 'go', 'python', 'json', 'bash', 'xml', 'css', 'yaml', 'sql', 'java', 'markdown'];

export function autoLang(text: string): string | null {
  if (!text || text.length > AUTO_MAX_BYTES) return null;
  try {
    const r = hljs.highlightAuto(text, AUTO_SUBSET);
    return r.language && r.relevance >= 8 ? r.language : null;
  } catch {
    return null;
  }
}

export function highlightBlock(text: string, lang: string | null): string {
  if (!lang || !hljs.getLanguage(lang)) return escapeHtml(text);
  try {
    return hljs.highlight(text, { language: lang, ignoreIllegals: true }).value;
  } catch {
    return escapeHtml(text);
  }
}

export function highlightLine(content: string, lang: string | null): string {
  if (!lang || !hljs.getLanguage(lang) || content.length > HL_LINE_MAX) return escapeHtml(content);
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

export function peekHighlight(content: string, lang: string): string | undefined {
  return cacheGet(`${lang} ${content}`);
}

export function canHighlight(lang: string | null): lang is string {
  return !!lang && !!hljs.getLanguage(lang);
}

const blockCache = new Map<string, { lines: string[]; chars: number }>();
const BLOCK_CACHE_MAX = 16;
const BLOCK_CACHE_MAX_CHARS = 1_000_000;
let blockCacheChars = 0;

const HL_REGEX_GRAMMAR_LINE_MAX = 4 * 1024;
const STRUCTURED_LANGS = new Set(['json', 'yaml', 'xml', 'css', 'scss', 'less', 'ini', 'properties', 'diff']);
const HL_LONG_LINES_BUDGET = 48 * 1024;
const HL_FALLBACK_MAX_LINES = 1_500;
const HL_FALLBACK_MAX_BYTES = 96 * 1024;
const HL_FALLBACK_CHUNK_LINES = 400;
const HL_FALLBACK_CHUNK_BYTES = 32 * 1024;

function lineLimitFor(lang: string): number {
  return STRUCTURED_LANGS.has(lang) ? HL_BLOCK_LINE_MAX : HL_REGEX_GRAMMAR_LINE_MAX;
}

function needsLineFallback(text: string, limit: number): boolean {
  let start = 0;
  let longBytes = 0;
  while (start < text.length) {
    const nl = text.indexOf('\n', start);
    const end = nl < 0 ? text.length : nl;
    const len = end - start;
    if (len > limit) return true;
    if (len > 2048) {
      longBytes += len;
      if (longBytes > HL_LONG_LINES_BUDGET) return true;
    }
    if (nl < 0) break;
    start = nl + 1;
  }
  return false;
}

function highlightBatchedFallback(text: string, lang: string, limit: number): string[] {
  const lines = text.split('\n');
  const out = new Array<string>(lines.length);
  let highlightedLines = 0;
  let highlightedBytes = 0;
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (line.length > limit || highlightedLines >= HL_FALLBACK_MAX_LINES || highlightedBytes >= HL_FALLBACK_MAX_BYTES) {
      out[i] = escapeHtml(line);
      i += 1;
      continue;
    }
    const start = i;
    let chunkBytes = 0;
    while (
      i < lines.length &&
      i - start < HL_FALLBACK_CHUNK_LINES &&
      highlightedLines + (i - start) < HL_FALLBACK_MAX_LINES &&
      lines[i].length <= limit &&
      chunkBytes + lines[i].length <= HL_FALLBACK_CHUNK_BYTES &&
      highlightedBytes + chunkBytes + lines[i].length <= HL_FALLBACK_MAX_BYTES
    ) {
      chunkBytes += lines[i].length + 1;
      i += 1;
    }
    const count = i - start;
    if (count === 0) {
      out[i] = escapeHtml(lines[i]);
      i += 1;
      continue;
    }
    const chunk = lines.slice(start, i).join('\n');
    try {
      const parsed = splitHighlighted(hljs.highlight(chunk, { language: lang, ignoreIllegals: true }).value);
      for (let j = 0; j < count; j++) out[start + j] = parsed[j] ?? escapeHtml(lines[start + j]);
    } catch {
      for (let j = 0; j < count; j++) out[start + j] = escapeHtml(lines[start + j]);
    }
    highlightedLines += count;
    highlightedBytes += chunkBytes;
  }
  return out;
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

export function highlightLines(text: string, lang: string | null, notify: () => void): string[] {
  if (!lang || text.length > HL_BLOCK_MAX) return text.split('\n').map(escapeHtml);
  if (!hljs.getLanguage(lang)) {
    if (EXTRA_GRAMMARS.has(lang)) void ensureExtraLanguage(lang, notify);
    return text.split('\n').map(escapeHtml);
  }
  const key = blockCacheKey(lang, text);
  const hit = blockCache.get(key);
  if (hit) {
    blockCache.delete(key);
    blockCache.set(key, hit);
    return hit.lines;
  }
  const limit = lineLimitFor(lang);
  let out: string[];
  if (needsLineFallback(text, limit)) {
    out = highlightBatchedFallback(text, lang, limit);
  } else {
    try {
      out = splitHighlighted(hljs.highlight(text, { language: lang, ignoreIllegals: true }).value);
    } catch {
      out = text.split('\n').map(escapeHtml);
    }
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

export function canonicalLang(tag: string | null | undefined, notify: () => void): string | null {
  if (!tag) return null;
  const raw = tag.toLowerCase();
  const t = fenceAliasMap.get(raw) ?? raw;
  const hit = langAliasMap.get(t);
  if (hit !== undefined) return hit;
  if (EXTRA_GRAMMARS.has(t)) {
    void ensureExtraLanguage(t, notify);
    return null;
  }
  const lang = hljs.getLanguage(t);
  if (!lang) return null;
  const ids = hljs.listLanguages();
  const resolved = ids.includes(t) ? t : (ids.find((id) => hljs.getLanguage(id) === lang) ?? null);
  if (resolved) langAliasMap.set(t, resolved);
  return resolved;
}
