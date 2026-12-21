// Reader extraction diagnostics, JS render diffing, embedded-document
// plain-text fallbacks, partial-load failure reporting, cached snapshot
// timestamps, one-off refresh without replacing saved evidence, and
// cross-domain redirect attribution (OT-23.04, OT-23.05, OT-23.10, OT-23.11,
// OT-23.12, OT-23.13, OT-23.14).
//
// Every structure carries `sourceUrl` so navigating between distinct local
// pages with a stale selection never leaks diagnostics or excerpts across URLs.

import type { BrowserAnnotation, BrowserPage } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';
import {
  compareExcerptAgainstPage,
  fallbackContentDigest,
  readAnnotationProvenance,
  readPageProvenance,
  type SourceProvenance,
} from './provenance.ts';

export interface BoundTextSelection {
  sourceUrl: string;
  text: string;
  selector?: string;
}

export interface SelectionBindingResult {
  valid: boolean;
  stale: boolean;
  activePageUrl: string;
  selectionSourceUrl: string | null;
  text: string;
  reason: string;
}

/** Validate a captured selection against the active page URL so a stale
 *  selection from Page A can never bind to Page B. */
export function bindSelectionToPage(
  selection: BoundTextSelection | null | undefined,
  activePageUrl: string,
): SelectionBindingResult {
  const active = activePageUrl.trim();
  if (!selection || !selection.text.trim()) {
    return {
      valid: false,
      stale: false,
      activePageUrl: active,
      selectionSourceUrl: selection?.sourceUrl ?? null,
      text: '',
      reason: 'No text selected on the current page.',
    };
  }
  const src = selection.sourceUrl.trim();
  if (!active || src !== active) {
    return {
      valid: false,
      stale: true,
      activePageUrl: active,
      selectionSourceUrl: src || null,
      text: '',
      reason: `Discarded stale selection from ${src || 'previous page'} (active page is ${active || 'none'}).`,
    };
  }
  return {
    valid: true,
    stale: false,
    activePageUrl: active,
    selectionSourceUrl: src,
    text: selection.text.trim(),
    reason: 'Selection bound to active page.',
  };
}

// ── OT-23.04: Omitted Reader sections ────────────────────────────────────────

export interface OmittedSectionInfo {
  sourceUrl: string;
  tag: string;
  label: string;
  count: number;
  charCount: number;
  reason: string;
  sampleHeadings: string[];
}

const OMITTED_TAG_META: Record<string, { label: string; reason: string }> = {
  nav: { label: 'Navigation', reason: 'Site navigation chrome omitted by Reader' },
  header: { label: 'Page header', reason: 'Top-level header boilerplate omitted by Reader' },
  footer: { label: 'Page footer', reason: 'Footer links and legal copy omitted by Reader' },
  aside: { label: 'Sidebar / aside', reason: 'Tangential sidebar content omitted by Reader' },
  script: { label: 'Scripts', reason: 'Executable script blocks stripped for safety' },
  style: { label: 'Stylesheets', reason: 'Inline stylesheet blocks stripped from text' },
};

function stripTags(html: string): string {
  return html
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, ' ')
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, ' ')
    .replace(/<[^>]+>/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

/** Analyze which HTML sections Reader extraction omitted (OT-23.04). */
export function analyzeOmittedSections(html: string, sourceUrl: string): OmittedSectionInfo[] {
  if (!html) return [];
  const buckets = new Map<string, OmittedSectionInfo>();

  for (const [tag, meta] of Object.entries(OMITTED_TAG_META)) {
    const re = new RegExp(`<${tag}\\b([^>]*)>([\\s\\S]*?)<\\/${tag}>`, 'gi');
    for (const m of html.matchAll(re)) {
      const attrs = m[1] ?? '';
      const inner = m[2] ?? '';
      const textLen = tag === 'script' || tag === 'style' ? inner.trim().length : stripTags(inner).length;
      const entry = buckets.get(tag) ?? {
        sourceUrl,
        tag,
        label: meta.label,
        count: 0,
        charCount: 0,
        reason: meta.reason,
        sampleHeadings: [],
      };
      entry.count += 1;
      entry.charCount += textLen;
      if (tag !== 'script' && tag !== 'style' && entry.sampleHeadings.length < 3) {
        const aria = /\baria-label\s*=\s*["']([^"']+)["']/i.exec(attrs)?.[1]?.trim();
        const heading = /<h[1-6]\b[^>]*>([\s\S]*?)<\/h[1-6]>/i.exec(inner)?.[1];
        const sample = aria || (heading ? stripTags(heading) : '');
        if (sample && !entry.sampleHeadings.includes(sample)) {
          entry.sampleHeadings.push(sample.slice(0, 80));
        }
      }
      buckets.set(tag, entry);
    }
  }

  // Hidden blocks (`hidden`, `aria-hidden="true"`, or inline `display:none`).
  const hiddenRe = /<([a-z][a-z0-9-]*)\b([^>]*\b(?:hidden\b|aria-hidden\s*=\s*["']true["']|style\s*=\s*["'][^"']*display\s*:\s*none)[^>]*)>([\s\S]*?)<\/\1>/gi;
  for (const m of html.matchAll(hiddenRe)) {
    const tag = (m[1] ?? '').toLowerCase();
    if (tag in OMITTED_TAG_META) continue;
    const text = stripTags(m[3] ?? '');
    if (!text) continue;
    const entry = buckets.get('hidden') ?? {
      sourceUrl,
      tag: 'hidden',
      label: 'Hidden sections',
      count: 0,
      charCount: 0,
      reason: 'Marked hidden or aria-hidden in page markup',
      sampleHeadings: [],
    };
    entry.count += 1;
    entry.charCount += text.length;
    buckets.set('hidden', entry);
  }

  return Array.from(buckets.values());
}

// ── OT-23.05: JavaScript rendering diff ──────────────────────────────────────

export interface JsRenderDiffInfo {
  sourceUrl: string;
  jsExecuted: boolean;
  baselineAvailable?: boolean;
  changed: boolean;
  addedLines: number;
  removedLines: number;
  addedChars: number;
  removedChars: number;
  summary: string;
  sampleAdditions: string[];
  sampleRemovals: string[];
  dynamicSignals: string[];
}

export function detectDynamicJsSignals(html: string): string[] {
  const lower = html.toLowerCase();
  const out: string[] = [];
  if (lower.includes('<noscript')) out.push('Page declares a <noscript> fallback block');
  if (lower.includes('__next_data__') || lower.includes('__nuxt__')) {
    out.push('Client hydration payload detected (__NEXT_DATA__ / __NUXT__)');
  }
  if (/id\s*=\s*["'](?:root|app)["']/.test(lower)) {
    out.push('Single-page application mount container detected');
  }
  if (lower.includes('<script')) out.push('Document includes executable <script> tags');
  return out;
}

/** Compare static HTML extraction against JS-rendered extraction (OT-23.05). */
export function compareJsRenderDiff(
  sourceUrl: string,
  staticMarkdown: string,
  renderedMarkdown: string,
  jsExecuted: boolean,
  htmlForSignals = '',
): JsRenderDiffInfo {
  const dynamicSignals = detectDynamicJsSignals(htmlForSignals);
  const staticLines = staticMarkdown
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
  const renderedLines = renderedMarkdown
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
  const staticSet = new Set(staticLines);
  const renderedSet = new Set(renderedLines);

  const sampleAdditions: string[] = [];
  let addedLines = 0;
  let addedChars = 0;
  for (const line of renderedLines) {
    if (!staticSet.has(line)) {
      addedLines += 1;
      addedChars += line.length;
      if (sampleAdditions.length < 6) sampleAdditions.push(line.slice(0, 160));
    }
  }

  const sampleRemovals: string[] = [];
  let removedLines = 0;
  let removedChars = 0;
  for (const line of staticLines) {
    if (!renderedSet.has(line)) {
      removedLines += 1;
      removedChars += line.length;
      if (sampleRemovals.length < 6) sampleRemovals.push(line.slice(0, 160));
    }
  }

  const changed = jsExecuted && (addedLines > 0 || removedLines > 0);
  const summary = !jsExecuted
    ? dynamicSignals.length > 0
      ? 'Fetched without JavaScript execution; dynamic sections may be missing or stale.'
      : 'Fetched without JavaScript execution; no dynamic app markers detected.'
    : changed
      ? `JavaScript rendering changed extracted text (+${addedLines} lines / +${addedChars} chars, -${removedLines} lines / -${removedChars} chars).`
      : 'JavaScript ran, and the extracted text matched static HTML.';

  return {
    sourceUrl,
    jsExecuted,
    changed,
    addedLines,
    removedLines,
    addedChars,
    removedChars,
    summary,
    sampleAdditions,
    sampleRemovals,
    dynamicSignals,
  };
}

// ── OT-23.10: Plain-text fallback for inaccessible embedded documents ────────

export interface EmbeddedDocumentFallback {
  sourceUrl: string;
  tag: string;
  src: string | null;
  title: string;
  mediaType: string | null;
  accessible: boolean;
  fallbackText: string;
  reason: string;
}

function resolveMaybeUrl(raw: string | null, base: string): string | null {
  if (!raw) return null;
  try {
    return new URL(raw, base).toString();
  } catch {
    return raw;
  }
}

function readAttr(attrs: string, name: string): string | null {
  const m = new RegExp(`\\b${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i').exec(attrs);
  const val = (m?.[1] ?? m?.[2] ?? m?.[3] ?? '').trim();
  return val || null;
}

/** Detect inaccessible embedded documents (`<iframe>`, `<object>`, `<embed>`)
 *  and return plain-text fallbacks bound to `sourceUrl` (OT-23.10). */
export function detectEmbeddedDocuments(html: string, sourceUrl: string): EmbeddedDocumentFallback[] {
  if (!html) return [];
  const out: EmbeddedDocumentFallback[] = [];
  const baseHost = (() => {
    try {
      return new URL(sourceUrl).hostname.toLowerCase();
    } catch {
      return '';
    }
  })();

  const pairedRe = /<(iframe|object)\b([^>]*)>([\s\S]*?)<\/\1>/gi;
  for (const m of html.matchAll(pairedRe)) {
    const tag = (m[1] ?? '').toLowerCase();
    const attrs = m[2] ?? '';
    const inner = stripTags(m[3] ?? '');
    const rawSrc = readAttr(attrs, 'src') ?? readAttr(attrs, 'data');
    const src = resolveMaybeUrl(rawSrc, sourceUrl);
    const mediaType = readAttr(attrs, 'type') ?? (src?.toLowerCase().endsWith('.pdf') ? 'application/pdf' : null);
    const title =
      readAttr(attrs, 'title') ??
      readAttr(attrs, 'aria-label') ??
      readAttr(attrs, 'name') ??
      src?.split('/').pop() ??
      'Embedded document';
    const targetHost = (() => {
      try {
        return src ? new URL(src).hostname.toLowerCase() : '';
      } catch {
        return '';
      }
    })();
    const crossOrigin = !!baseHost && !!targetHost && baseHost !== targetHost;
    const isPdf = (mediaType ?? '').toLowerCase().includes('pdf');
    const reason = isPdf
      ? 'Embedded PDF document cannot be parsed inline by Reader mode'
      : tag === 'iframe' && crossOrigin
        ? 'Cross-origin <iframe> cannot be read inline by Reader mode'
        : tag === 'object'
          ? 'Embedded <object> document is inaccessible in Reader mode'
          : 'Embedded frame content is excluded from static Reader extraction';
    const fallbackText =
      inner.slice(0, 600) ||
      `[Plain-text fallback] ${title} (${mediaType ?? tag}) at ${src ?? 'inline embed'}. Open in Live view or download the source document to inspect its contents.`;
    out.push({
      sourceUrl,
      tag,
      src,
      title,
      mediaType,
      accessible: false,
      fallbackText,
      reason,
    });
  }

  const embedRe = /<embed\b([^>]*)\/?>/gi;
  for (const m of html.matchAll(embedRe)) {
    const attrs = m[1] ?? '';
    const src = resolveMaybeUrl(readAttr(attrs, 'src'), sourceUrl);
    const mediaType = readAttr(attrs, 'type') ?? (src?.toLowerCase().endsWith('.pdf') ? 'application/pdf' : null);
    const title = readAttr(attrs, 'title') ?? readAttr(attrs, 'aria-label') ?? src?.split('/').pop() ?? 'Embedded document';
    out.push({
      sourceUrl,
      tag: 'embed',
      src,
      title,
      mediaType,
      accessible: false,
      fallbackText: `[Plain-text fallback] ${title} (${mediaType ?? 'embed'}) at ${src ?? 'inline embed'}. Open in Live view or download the source document to inspect its contents.`,
      reason: 'Plugin or binary <embed> document is inaccessible in Reader mode',
    });
  }

  return out;
}

// ── OT-23.11: Partial-load failed resources ──────────────────────────────────

export interface FailedResourceItem {
  sourceUrl: string;
  url: string;
  resourceType: string;
  status: number | null;
  reason: string;
}

export interface PartialLoadSummary {
  sourceUrl: string;
  partial: boolean;
  failedCount: number;
  resources: FailedResourceItem[];
}

/** Collect failed subresources strictly for `sourceUrl` (OT-23.11). */
export function collectPartialLoadReport(
  sourceUrl: string,
  candidates: readonly FailedResourceItem[],
): PartialLoadSummary {
  const resources = candidates.filter((r) => r.sourceUrl === sourceUrl);
  return {
    sourceUrl,
    partial: resources.length > 0,
    failedCount: resources.length,
    resources,
  };
}

// ── OT-23.12: Cached snapshot last successful retrieval time ─────────────────

export interface SnapshotCacheStatus {
  sourceUrl: string;
  fromCache: boolean;
  lastSuccessfulAt: string;
  contentSha256: string;
  label: string;
}

export type ExtendedBrowserPage = BrowserPage & {
  fetched_at?: string;
  last_successful_at?: string;
  content_sha256?: string;
  from_cache?: boolean;
  preserved_cache?: boolean;
  canonical_url?: string;
  provenance?: SourceProvenance;
  diagnostics?: {
    source_url: string;
    omitted_sections?: Array<{
      source_url: string;
      tag: string;
      label: string;
      count: number;
      char_count: number;
      reason: string;
      sample_headings: string[];
    }>;
    js_render_diff?: {
      source_url: string;
      js_executed: boolean;
      baseline_available?: boolean;
      changed: boolean;
      added_lines: number;
      removed_lines: number;
      added_chars: number;
      removed_chars: number;
      summary: string;
      sample_additions: string[];
      sample_removals: string[];
      dynamic_signals: string[];
    };
    embedded_documents?: Array<{
      source_url: string;
      tag: string;
      src: string | null;
      title: string;
      media_type: string | null;
      accessible: boolean;
      fallback_text: string;
      reason: string;
    }>;
    partial_load?: {
      source_url: string;
      partial: boolean;
      failed_count: number;
      resources: Array<{
        source_url: string;
        url: string;
        resource_type: string;
        status: number | null;
        reason: string;
      }>;
    };
    redirect?: {
      requested_url: string;
      final_url: string;
      requested_host: string;
      final_host: string;
      redirected: boolean;
      cross_domain: boolean;
      hops: string[];
    };
    canonical_url?: string;
  };
  auth_status?: {
    source_url: string;
    domain: string;
    expired: boolean;
    severity: 'ok' | 'expiring_soon' | 'expired';
    redirected_to_login: boolean;
    reason: string;
    action_hint: string;
  };
};

/** Describe whether the rendered page is a cached snapshot and expose its last
 *  successful retrieval timestamp without mutating it on local cache reuse (OT-23.12). */
export function describeSnapshotCache(
  page: BrowserPage,
  nowIso?: string,
  opts?: { fromLocalCache?: boolean },
): SnapshotCacheStatus {
  const ext = page as ExtendedBrowserPage;
  const prov = readPageProvenance(page, nowIso);
  const lastSuccessfulAt = ext.last_successful_at || ext.fetched_at || prov?.fetched_at || nowIso || new Date().toISOString();
  const fromCache = Boolean(ext.from_cache || opts?.fromLocalCache);
  const contentSha256 = ext.content_sha256 || prov?.content_sha256 || fallbackContentDigest(page.markdown || page.html || '');
  const label = fromCache
    ? `Cached snapshot · Last retrieved ${lastSuccessfulAt}`
    : `Fresh retrieval · ${lastSuccessfulAt}`;
  return {
    sourceUrl: page.url,
    fromCache,
    lastSuccessfulAt,
    contentSha256,
    label,
  };
}

// ── OT-23.13: One-off refresh without replacing saved research evidence ──────

export interface OneOffRefreshPreview {
  sourceUrl: string;
  savedFetchedAt: string;
  savedContentSha256: string;
  freshFetchedAt: string;
  freshContentSha256: string;
  freshMarkdown: string;
  changedFromSaved: boolean;
  preservedEvidenceCount: number;
  driftedMarkIds: string[];
  summary: string;
}

/** Build a temporary one-off live refresh preview WITHOUT mutating the saved
 *  research snapshot or any saved annotation's immutable provenance (OT-23.13). */
export function createOneOffRefreshPreview(opts: {
  savedPage: BrowserPage;
  savedAnnotations: readonly BrowserAnnotation[];
  freshPage: BrowserPage;
  freshFetchedAt?: string;
}): OneOffRefreshPreview | null {
  if (opts.savedPage.url !== opts.freshPage.url) return null;
  const savedProv = readPageProvenance(opts.savedPage)!;
  const freshProv = readPageProvenance(opts.freshPage, opts.freshFetchedAt)!;
  const freshAt = opts.freshFetchedAt || freshProv.fetched_at;

  const scopedMarks = opts.savedAnnotations.filter((a) => a.url === opts.savedPage.url);
  const driftedMarkIds: string[] = [];
  for (const mark of scopedMarks) {
    const prov = readAnnotationProvenance(mark);
    const cmp = compareExcerptAgainstPage(prov, opts.freshPage.markdown || '', freshAt, {
      currentContentSha256: freshProv.content_sha256,
    });
    if (cmp.status === 'excerpt_changed') {
      driftedMarkIds.push(mark.id);
    }
  }

  const changedFromSaved = savedProv.content_sha256 !== freshProv.content_sha256;
  const summary = changedFromSaved
    ? `Live page differs from your saved snapshot (${plural(scopedMarks.length, 'saved mark')} preserved untouched; ${plural(driftedMarkIds.length, 'excerpt')} changed).`
    : `Live page matches your saved snapshot (${plural(scopedMarks.length, 'saved mark')} preserved untouched).`;

  return {
    sourceUrl: opts.savedPage.url,
    savedFetchedAt: savedProv.fetched_at,
    savedContentSha256: savedProv.content_sha256,
    freshFetchedAt: freshAt,
    freshContentSha256: freshProv.content_sha256,
    freshMarkdown: opts.freshPage.markdown,
    changedFromSaved,
    preservedEvidenceCount: scopedMarks.length,
    driftedMarkIds,
    summary,
  };
}

// ── OT-23.14: Cross-domain redirect destination ──────────────────────────────

export interface RedirectInfo {
  requestedUrl: string;
  finalUrl: string;
  requestedHost: string;
  finalHost: string;
  redirected: boolean;
  crossDomain: boolean;
  hops: string[];
  summary: string;
}

function extractHost(url: string): string {
  try {
    return new URL(url.trim()).hostname.toLowerCase();
  } catch {
    return '';
  }
}

/** Detect and describe cross-domain (and same-domain) redirects (OT-23.14). */
export function analyzeCrossDomainRedirect(
  requestedUrl: string,
  finalUrl: string,
  hops: readonly string[] = [],
): RedirectInfo {
  const req = requestedUrl.trim();
  const fin = finalUrl.trim();
  const requestedHost = extractHost(req);
  const finalHost = extractHost(fin);
  const redirected = !!req && !!fin && req !== fin;
  const crossDomain = redirected && !!requestedHost && !!finalHost && requestedHost !== finalHost;
  const chain = hops.length > 0 ? [...hops] : redirected ? [req, fin] : fin ? [fin] : [];
  const summary = crossDomain
    ? `Redirected across domains: ${requestedHost} → ${finalHost} (${fin})`
    : redirected
      ? `Redirected to ${fin}`
      : '';
  return {
    requestedUrl: req,
    finalUrl: fin,
    requestedHost,
    finalHost,
    redirected,
    crossDomain,
    hops: chain,
    summary,
  };
}

// ── Combined resolver bound to `page.url` ────────────────────────────────────

export interface PageDiagnosticsBundle {
  sourceUrl: string;
  omittedSections: OmittedSectionInfo[];
  jsRenderDiff: JsRenderDiffInfo;
  embeddedDocuments: EmbeddedDocumentFallback[];
  partialLoad: PartialLoadSummary;
  cacheStatus: SnapshotCacheStatus;
  redirect: RedirectInfo;
  canonicalUrl: string;
}

/** Resolve all Reader diagnostics for `page`, preferring server-computed
 *  diagnostics when present and strictly binding every item to `page.url`. */
export function resolvePageDiagnostics(
  page: BrowserPage,
  opts?: {
    requestedUrl?: string;
    staticMarkdown?: string;
    failedResources?: readonly FailedResourceItem[];
    fromLocalCache?: boolean;
    nowIso?: string;
  },
): PageDiagnosticsBundle {
  const ext = page as ExtendedBrowserPage;
  const srv = ext.diagnostics && ext.diagnostics.source_url === page.url ? ext.diagnostics : null;

  const omittedSections: OmittedSectionInfo[] = srv?.omitted_sections
    ? srv.omitted_sections
        .filter((s) => s.source_url === page.url)
        .map((s) => ({
          sourceUrl: s.source_url,
          tag: s.tag,
          label: s.label,
          count: s.count,
          charCount: s.char_count,
          reason: s.reason,
          sampleHeadings: s.sample_headings,
        }))
    : analyzeOmittedSections(page.html || '', page.url);

  const jsRenderDiff: JsRenderDiffInfo & { baselineAvailable?: boolean } = srv?.js_render_diff
    ? {
        sourceUrl: srv.js_render_diff.source_url,
        jsExecuted: srv.js_render_diff.js_executed,
        baselineAvailable: srv.js_render_diff.baseline_available !== false,
        changed: srv.js_render_diff.changed,
        addedLines: srv.js_render_diff.added_lines,
        removedLines: srv.js_render_diff.removed_lines,
        addedChars: srv.js_render_diff.added_chars,
        removedChars: srv.js_render_diff.removed_chars,
        summary: srv.js_render_diff.summary,
        sampleAdditions: srv.js_render_diff.sample_additions,
        sampleRemovals: srv.js_render_diff.sample_removals,
        dynamicSignals: srv.js_render_diff.dynamic_signals,
      }
    : compareJsRenderDiff(
        page.url,
        opts?.staticMarkdown ?? page.markdown,
        page.markdown,
        !page.degraded,
        page.html || '',
      );

  const embeddedDocuments: EmbeddedDocumentFallback[] = srv?.embedded_documents
    ? srv.embedded_documents
        .filter((d) => d.source_url === page.url)
        .map((d) => ({
          sourceUrl: d.source_url,
          tag: d.tag,
          src: d.src,
          title: d.title,
          mediaType: d.media_type,
          accessible: d.accessible,
          fallbackText: d.fallback_text,
          reason: d.reason,
        }))
    : detectEmbeddedDocuments(page.html || '', page.url);

  const srvFailed: FailedResourceItem[] =
    srv?.partial_load?.resources?.map((r) => ({
      sourceUrl: r.source_url,
      url: r.url,
      resourceType: r.resource_type,
      status: r.status,
      reason: r.reason,
    })) ?? [];
  const partialLoad = collectPartialLoadReport(page.url, [
    ...srvFailed,
    ...(opts?.failedResources ?? []),
  ]);

  const cacheStatus = describeSnapshotCache(page, opts?.nowIso, {
    fromLocalCache: opts?.fromLocalCache,
  });
  const redirect = srv?.redirect
    ? analyzeCrossDomainRedirect(srv.redirect.requested_url, srv.redirect.final_url, srv.redirect.hops)
    : analyzeCrossDomainRedirect(opts?.requestedUrl || page.url, page.url);
  const canonicalUrl = srv?.canonical_url || ext.canonical_url || page.url;

  return {
    sourceUrl: page.url,
    omittedSections,
    jsRenderDiff,
    embeddedDocuments,
    partialLoad,
    cacheStatus,
    redirect,
    canonicalUrl,
  };
}
