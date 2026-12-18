import { compileSafeRegExp } from '../../../lib/regexCache.ts';
// Pure helpers for Find in Path: seeding the query from a single-line editor
// selection and splitting preview text into highlighted match segments.
// Kept rune-free so `node --test` can import it directly.

export interface HighlightSegment {
  text: string;
  hit: boolean;
}

export interface MatchHighlightOpts {
  caseSensitive?: boolean;
  regex?: boolean;
  wholeWord?: boolean;
}

const MAX_SEED_LENGTH = 200;

/** Return `selText` when it is a non-empty single-line editor selection suitable
 *  for seeding Find in Path (`⌘⇧F`), else `null` (preserving the prior query). */
export function seedQueryFromSelection(selText: string | null | undefined): string | null {
  if (!selText) return null;
  if (selText.includes('\n') || selText.includes('\r')) return null;
  if (selText.trim().length === 0) return null;
  if (selText.length > MAX_SEED_LENGTH) return null;
  return selText;
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** Precompile a global match-highlighting RegExp once per query/options change. */
export function compileHighlightRegex(
  query: string,
  opts: MatchHighlightOpts = {},
): RegExp | null {
  if (!query) return null;
  let pattern = opts.regex ? query : escapeRegExp(query);
  if (opts.wholeWord) pattern = `\\b(?:${pattern})\\b`;
  return compileSafeRegExp(pattern, opts.caseSensitive ? 'g' : 'gi');
}

/** Split `text` using a precompiled global RegExp (avoids per-row RegExp compilation). */
export function highlightMatchSegmentsWithRegex(
  text: string,
  re: RegExp | null,
): HighlightSegment[] {
  if (!text) return [];
  if (!re) return [{ text, hit: false }];
  re.lastIndex = 0;
  const out: HighlightSegment[] = [];
  let cursor = 0;
  let guard = 0;
  for (let m = re.exec(text); m && guard < 200; m = re.exec(text), guard++) {
    const start = m.index;
    const len = m[0].length;
    if (len === 0) {
      re.lastIndex = start + 1;
      if (re.lastIndex > text.length) break;
      continue;
    }
    if (start > cursor) out.push({ text: text.slice(cursor, start), hit: false });
    out.push({ text: text.slice(start, start + len), hit: true });
    cursor = start + len;
  }
  if (out.length === 0) return [{ text, hit: false }];
  if (cursor < text.length) out.push({ text: text.slice(cursor), hit: false });
  return out;
}

const HIGHLIGHT_RE_CACHE = new Map<string, RegExp | null>();
const HIGHLIGHT_RE_CACHE_CAP = 64;

function cachedHighlightRegex(query: string, opts: MatchHighlightOpts): RegExp | null {
  const key = `${opts.caseSensitive ? 1 : 0}:${opts.regex ? 1 : 0}:${opts.wholeWord ? 1 : 0}:${query}`;
  if (HIGHLIGHT_RE_CACHE.has(key)) return HIGHLIGHT_RE_CACHE.get(key) ?? null;
  const re = compileHighlightRegex(query, opts);
  if (HIGHLIGHT_RE_CACHE.size >= HIGHLIGHT_RE_CACHE_CAP) {
    const oldest = HIGHLIGHT_RE_CACHE.keys().next().value;
    if (oldest !== undefined) HIGHLIGHT_RE_CACHE.delete(oldest);
  }
  HIGHLIGHT_RE_CACHE.set(key, re);
  return re;
}

/** Split `text` into matched / unmatched segments for highlighting in Find in Path
 *  and Quick Open result rows. Never throws on malformed regexes or zero-length matches. */
export function highlightMatchSegments(
  text: string,
  query: string,
  opts: MatchHighlightOpts = {},
): HighlightSegment[] {
  if (!text || !query) return text ? [{ text, hit: false }] : [];
  return highlightMatchSegmentsWithRegex(text, cachedHighlightRegex(query, opts));
}
