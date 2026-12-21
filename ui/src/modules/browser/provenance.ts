// Immutable source provenance for Browser pages, DOM annotations, and
// Browser-to-agent handoff packets (OT-23.01). Mirrors
// `crates/otto-browser/src/provenance.rs`.

import type { BrowserAnnotation, BrowserPage } from '../../lib/api/types';
import { safeJsonParseObject } from '../../lib/safeJson.ts';

export interface QuoteAnchor {
  exact: string;
  prefix?: string;
  suffix?: string;
}

export interface SourceProvenance {
  url: string;
  title: string;
  fetched_at: string;
  content_sha256: string;
  selector?: string;
  quote_anchor?: QuoteAnchor;
  excerpt_sha256?: string;
}

export type DriftStatus = 'verified' | 'page_changed_quote_intact' | 'excerpt_changed';

export interface ProvenanceComparison {
  status: DriftStatus;
  url: string;
  title: string;
  selector: string | null;
  saved_fetched_at: string;
  current_fetched_at: string;
  saved_content_sha256: string;
  current_content_sha256: string;
  saved_excerpt: string;
  current_excerpt: string | null;
  diff_lines: string[];
}

export type BrowserPageWithProvenance = BrowserPage & {
  fetched_at?: string;
  content_sha256?: string;
  provenance?: SourceProvenance;
};

export type BrowserAnnotationWithProvenance = BrowserAnnotation & {
  provenance?: SourceProvenance;
};

const DEFAULT_CONTEXT_CHARS = 64;
const MAX_LOCAL_RECORDS = 500;
const storageKey = (workspaceId: string) => `otto_browser_provenance_v1:${workspaceId}`;

/** Deterministic non-cryptographic fallback digest (64 hex chars) when a server
 *  SHA-256 is unavailable (older daemons or offline comparisons). */
export function fallbackContentDigest(text: string): string {
  // Four independent FNV-1a / Murmur-style 32-bit lanes -> 32 hex chars, doubled
  // with length + byte-sum lanes -> deterministic 64-char hex fingerprint.
  let h1 = 0x811c9dc5;
  let h2 = 0x9e3779b1;
  let h3 = 0x85ebca77;
  let h4 = 0xc2b2ae3d;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b) >>> 0;
    h3 = Math.imul(h3 ^ ((c << 5) | (c >>> 3)), 0xc2b2ae35) >>> 0;
    h4 = Math.imul(h4 ^ (c ^ (i * 31)), 0x27d4eb2f) >>> 0;
  }
  const hex = (n: number) => (n >>> 0).toString(16).padStart(8, '0');
  const lenHex = hex(text.length);
  return `${hex(h1)}${hex(h2)}${hex(h3)}${hex(h4)}${hex(h1 ^ h3)}${hex(h2 ^ h4)}${lenHex}${hex(h1 + h4)}`;
}

/** Build a W3C TextQuoteSelector-style anchor from `pageText` and `quote`. */
export function buildQuoteAnchor(
  pageText: string,
  quote: string,
  contextChars = DEFAULT_CONTEXT_CHARS,
): QuoteAnchor {
  const exact = quote.trim();
  if (!exact) return { exact: '' };
  const idx = pageText.indexOf(exact);
  if (idx < 0) return { exact };
  const before = pageText.slice(Math.max(0, idx - contextChars), idx);
  const after = pageText.slice(idx + exact.length, idx + exact.length + contextChars);
  return {
    exact,
    ...(before ? { prefix: before } : {}),
    ...(after ? { suffix: after } : {}),
  };
}

/** Extract immutable page provenance from a `BrowserPage` response. */
export function readPageProvenance(page: BrowserPage | null | undefined, nowIso?: string): SourceProvenance | null {
  if (!page) return null;
  const ext = page as BrowserPageWithProvenance;
  if (ext.provenance && ext.provenance.content_sha256 && ext.provenance.fetched_at) {
    return ext.provenance;
  }
  const source = page.markdown || page.html || '';
  return {
    url: page.url,
    title: page.title || page.url,
    fetched_at: ext.fetched_at || nowIso || new Date().toISOString(),
    content_sha256: ext.content_sha256 || fallbackContentDigest(source),
  };
}

/** Build immutable excerpt provenance at the moment a reader/live mark is created. */
export function buildExcerptProvenance(opts: {
  url: string;
  title: string;
  fetchedAt: string;
  contentSha256: string;
  selector: string;
  exactText: string;
  pageText?: string;
}): SourceProvenance {
  const exact = opts.exactText.trim();
  return {
    url: opts.url,
    title: opts.title || opts.url,
    fetched_at: opts.fetchedAt,
    content_sha256: opts.contentSha256,
    selector: opts.selector,
    quote_anchor: exact
      ? opts.pageText
        ? buildQuoteAnchor(opts.pageText, exact)
        : { exact }
      : undefined,
    excerpt_sha256: exact ? fallbackContentDigest(exact) : undefined,
  };
}

function readWorkspaceMap(workspaceId: string): Record<string, SourceProvenance> {
  if (!workspaceId || typeof localStorage === 'undefined') return {};
  try {
    const raw = localStorage.getItem(storageKey(workspaceId));
    return safeJsonParseObject<Record<string, SourceProvenance>>(raw, {});
  } catch {
    return {};
  }
}

function writeWorkspaceMap(workspaceId: string, map: Record<string, SourceProvenance>): void {
  if (!workspaceId || typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(storageKey(workspaceId), JSON.stringify(map));
  } catch {
    /* ignore quota / private mode */
  }
}

/** Store immutable provenance for `(workspaceId, annotationId)` in localStorage.
 *  Never overwrites an existing entry so the original retrieval date & digest stay immutable. */
export function saveImmutableProvenance(
  workspaceId: string,
  annotationId: string,
  provenance: SourceProvenance,
): SourceProvenance {
  if (!workspaceId || !annotationId) return provenance;
  const map = readWorkspaceMap(workspaceId);
  if (map[annotationId]) return map[annotationId];
  const keys = Object.keys(map);
  if (keys.length >= MAX_LOCAL_RECORDS) {
    keys.sort((a, b) => (map[a]?.fetched_at ?? '').localeCompare(map[b]?.fetched_at ?? ''));
    delete map[keys[0]];
  }
  map[annotationId] = provenance;
  writeWorkspaceMap(workspaceId, map);
  return provenance;
}

export function loadImmutableProvenance(workspaceId: string, annotationId: string): SourceProvenance | null {
  if (!workspaceId || !annotationId) return null;
  const map = readWorkspaceMap(workspaceId);
  return map[annotationId] ?? null;
}

export function removeImmutableProvenance(workspaceId: string, annotationId: string): void {
  if (!workspaceId || !annotationId) return;
  const map = readWorkspaceMap(workspaceId);
  if (annotationId in map) {
    delete map[annotationId];
    writeWorkspaceMap(workspaceId, map);
  }
}

/** Resolve the immutable provenance for an annotation, preferring the server-sent
 *  `provenance` field, then local immutable cache, then a deterministic fallback. */
export function readAnnotationProvenance(annotation: BrowserAnnotation): SourceProvenance {
  const ext = annotation as BrowserAnnotationWithProvenance;
  if (ext.provenance && ext.provenance.content_sha256 && ext.provenance.fetched_at) {
    return ext.provenance;
  }
  const local = loadImmutableProvenance(annotation.workspace_id, annotation.id);
  if (local) return local;
  const exact = (annotation.text || annotation.excerpt || '').trim();
  return {
    url: annotation.url,
    title: annotation.url,
    fetched_at: annotation.created_at,
    content_sha256: fallbackContentDigest(exact),
    selector: annotation.selector,
    quote_anchor: exact ? { exact } : undefined,
    excerpt_sha256: exact ? fallbackContentDigest(exact) : undefined,
  };
}

export function shortDigest(sha256: string, len = 10): string {
  return sha256.slice(0, len);
}

/** Format a human-readable attribution line for tooltips, notes, and handoffs. */
export function formatProvenanceAttribution(prov: SourceProvenance): string {
  const title = prov.title && prov.title !== prov.url ? `${prov.title} · ` : '';
  const selector = prov.selector ? ` · ${prov.selector}` : '';
  return `${title}${prov.url} · Captured ${prov.fetched_at} · #${shortDigest(prov.content_sha256)}${selector}`;
}

/** Format a Browser-to-agent handoff excerpt carrying immutable source provenance. */
export function formatHandoffExcerptWithProvenance(excerpt: string, prov: SourceProvenance): string {
  const trimmed = excerpt.trim();
  const header = `[Source: ${prov.url} | Title: ${prov.title} | Fetched: ${prov.fetched_at} | SHA-256: ${prov.content_sha256}${prov.selector ? ` | Selector: ${prov.selector}` : ''}]`;
  return trimmed ? `${header}\n${trimmed}` : header;
}

function locateAnchoredReplacement(pageText: string, anchor: QuoteAnchor): string | null {
  const prefix = (anchor.prefix ?? '').trim();
  const suffix = (anchor.suffix ?? '').trim();
  let start = -1;
  if (prefix) {
    const probe = prefix.slice(-24);
    const idx = pageText.indexOf(probe);
    if (idx >= 0) start = idx + probe.length;
  }
  let end = -1;
  if (suffix) {
    const probe = suffix.slice(0, 24);
    const from = start >= 0 ? start : 0;
    const idx = pageText.indexOf(probe, from);
    if (idx >= 0) end = idx;
  }
  if (start >= 0 && end >= start) {
    const slice = pageText.slice(start, end).trim();
    return slice || null;
  }
  if (start >= 0) {
    const rest = pageText.slice(start).trimStart();
    const para = rest.split('\n\n')[0]?.trim() ?? '';
    return para ? para.slice(0, 1000) : null;
  }
  if (end >= 0) {
    const before = pageText.slice(0, end).trimEnd();
    const parts = before.split('\n\n');
    const para = parts[parts.length - 1]?.trim() ?? '';
    return para ? para.slice(-1000) : null;
  }
  return null;
}

function lineDiff(saved: string, current: string): string[] {
  const oldLines = saved ? saved.split('\n') : [];
  const newLines = current ? current.split('\n') : [];
  const out: string[] = [];
  const max = Math.max(oldLines.length, newLines.length);
  for (let i = 0; i < max; i++) {
    const a = oldLines[i];
    const b = newLines[i];
    if (a !== undefined && b !== undefined) {
      if (a === b) out.push(`  ${a}`);
      else {
        out.push(`- ${a}`);
        out.push(`+ ${b}`);
      }
    } else if (a !== undefined) {
      out.push(`- ${a}`);
    } else if (b !== undefined) {
      out.push(`+ ${b}`);
    }
  }
  return out;
}

/** Compare a saved excerpt's immutable provenance against a current page render
 *  (returning `verified`, `page_changed_quote_intact`, or `excerpt_changed` with
 *  visible `- ` / `+ ` diff lines and dated attribution). */
export function compareExcerptAgainstPage(
  saved: SourceProvenance,
  currentPageText: string,
  currentFetchedAt: string,
  opts?: { currentContentSha256?: string; currentSelectorText?: string | null },
): ProvenanceComparison {
  const currentSha = opts?.currentContentSha256 || fallbackContentDigest(currentPageText);
  const savedExcerpt = (saved.quote_anchor?.exact ?? '').trim();
  const hashMatches = currentSha === saved.content_sha256;
  const exactFound = !!savedExcerpt && currentPageText.includes(savedExcerpt);

  if (hashMatches && (!savedExcerpt || exactFound)) {
    return {
      status: 'verified',
      url: saved.url,
      title: saved.title,
      selector: saved.selector ?? null,
      saved_fetched_at: saved.fetched_at,
      current_fetched_at: currentFetchedAt,
      saved_content_sha256: saved.content_sha256,
      current_content_sha256: currentSha,
      saved_excerpt: savedExcerpt,
      current_excerpt: savedExcerpt || null,
      diff_lines: [],
    };
  }

  if (exactFound) {
    return {
      status: 'page_changed_quote_intact',
      url: saved.url,
      title: saved.title,
      selector: saved.selector ?? null,
      saved_fetched_at: saved.fetched_at,
      current_fetched_at: currentFetchedAt,
      saved_content_sha256: saved.content_sha256,
      current_content_sha256: currentSha,
      saved_excerpt: savedExcerpt,
      current_excerpt: savedExcerpt,
      diff_lines: [],
    };
  }

  const selText = opts?.currentSelectorText?.trim() || null;
  const currentExcerpt =
    selText ||
    (saved.quote_anchor ? locateAnchoredReplacement(currentPageText, saved.quote_anchor) : null);

  return {
    status: 'excerpt_changed',
    url: saved.url,
    title: saved.title,
    selector: saved.selector ?? null,
    saved_fetched_at: saved.fetched_at,
    current_fetched_at: currentFetchedAt,
    saved_content_sha256: saved.content_sha256,
    current_content_sha256: currentSha,
    saved_excerpt: savedExcerpt,
    current_excerpt: currentExcerpt,
    diff_lines: lineDiff(savedExcerpt, currentExcerpt ?? ''),
  };
}
