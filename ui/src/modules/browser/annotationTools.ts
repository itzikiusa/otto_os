// Annotation fidelity helpers:
// - OT-23.06: Compare a reader selection against its live DOM element
// - OT-23.07: Re-anchor annotations using surrounding text after layout changes
// - OT-23.08: Group unresolved annotations by source domain
// - OT-23.09: Export selected marks to a single referenced Vault note
// - OT-23.18: Show when an annotated element lives inside a frame
// - OT-23.26: Notify the user when a saved DOM annotation now matches multiple elements

import type { BrowserAnnotation } from '../../lib/api/types';
import {
  readAnnotationProvenance,
  shortDigest,
  type QuoteAnchor,
  type SourceProvenance,
} from './provenance.ts';

function collapseWs(s: string): string {
  return s.replace(/\s+/g, ' ').trim();
}

function lineDiff(left: string, right: string): string[] {
  const a = left ? left.split('\n') : [];
  const b = right ? right.split('\n') : [];
  const out: string[] = [];
  const max = Math.max(a.length, b.length);
  for (let i = 0; i < max; i++) {
    const l = a[i];
    const r = b[i];
    if (l !== undefined && r !== undefined) {
      if (l === r) out.push(`  ${l}`);
      else {
        out.push(`- ${l}`);
        out.push(`+ ${r}`);
      }
    } else if (l !== undefined) {
      out.push(`- ${l}`);
    } else if (r !== undefined) {
      out.push(`+ ${r}`);
    }
  }
  return out;
}

// ── OT-23.06: Compare reader selection against live DOM element ──────────────

export type ReaderLiveStatus =
  | 'aligned'
  | 'formatting_diff'
  | 'content_mismatch'
  | 'missing_in_live'
  | 'unavailable'
  | 'stale_source_mismatch';

export interface ReaderLiveComparison {
  sourceUrl: string;
  activePageUrl: string;
  boundToActivePage: boolean;
  status: ReaderLiveStatus;
  selector: string;
  readerText: string;
  liveText: string | null;
  liveTag: string | null;
  matchCount: number;
  diffLines: string[];
}

export function compareReaderToLiveDom(opts: {
  sourceUrl: string;
  activePageUrl: string;
  selector: string;
  readerText: string;
  liveText: string | null;
  liveTag?: string | null;
  matchCount?: number;
  /** True when the live document could not be queried/read (OT-23.06). */
  unavailable?: boolean;
}): ReaderLiveComparison {
  const readerText = opts.readerText.trim();
  if (opts.sourceUrl.trim() !== opts.activePageUrl.trim()) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: false,
      status: 'stale_source_mismatch',
      selector: opts.selector,
      readerText,
      liveText: null,
      liveTag: null,
      matchCount: 0,
      diffLines: [],
    };
  }
  if (opts.unavailable) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: true,
      status: 'unavailable',
      selector: opts.selector,
      readerText,
      liveText: null,
      liveTag: null,
      matchCount: 0,
      diffLines: [],
    };
  }
  const matchCount = opts.matchCount ?? (opts.liveText !== null ? 1 : 0);
  if (opts.liveText === null || matchCount === 0) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: true,
      status: 'missing_in_live',
      selector: opts.selector,
      readerText,
      liveText: null,
      liveTag: opts.liveTag ?? null,
      matchCount: 0,
      diffLines: [],
    };
  }
  const liveText = opts.liveText.trim();
  if (readerText === liveText) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: true,
      status: 'aligned',
      selector: opts.selector,
      readerText,
      liveText,
      liveTag: opts.liveTag ?? null,
      matchCount,
      diffLines: [],
    };
  }
  const status: ReaderLiveStatus =
    collapseWs(readerText) === collapseWs(liveText) ? 'formatting_diff' : 'content_mismatch';
  return {
    sourceUrl: opts.sourceUrl,
    activePageUrl: opts.activePageUrl,
    boundToActivePage: true,
    status,
    selector: opts.selector,
    readerText,
    liveText,
    liveTag: opts.liveTag ?? null,
    matchCount,
    diffLines: lineDiff(readerText, liveText),
  };
}

// ── OT-23.07: Re-anchor annotations using surrounding text ───────────────────

export interface BlockCandidate {
  selector: string;
  text: string;
}

export type ReanchorStatus =
  | 'selector_intact'
  | 'reanchored'
  | 'ambiguous'
  | 'unresolved'
  | 'stale_source_mismatch';

export interface ReanchorResult {
  sourceUrl: string;
  activePageUrl: string;
  boundToActivePage: boolean;
  status: ReanchorStatus;
  originalSelector: string;
  resolvedSelector: string | null;
  confidence: number;
  matchedText: string | null;
  candidateCount: number;
  matchedBy: 'selector' | 'exact_with_context' | 'exact_unique' | 'none';
}

/** Re-anchor an annotation when layout changes broke its CSS selector, using
 *  surrounding `prefix` and `suffix` text to disambiguate candidates (OT-23.07). */
export function reanchorAnnotation(opts: {
  sourceUrl: string;
  activePageUrl: string;
  originalSelector: string;
  anchor: QuoteAnchor;
  selectorMatches?: readonly BlockCandidate[];
  candidates: readonly BlockCandidate[];
}): ReanchorResult {
  if (opts.sourceUrl.trim() !== opts.activePageUrl.trim()) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: false,
      status: 'stale_source_mismatch',
      originalSelector: opts.originalSelector,
      resolvedSelector: null,
      confidence: 0,
      matchedText: null,
      candidateCount: 0,
      matchedBy: 'none',
    };
  }

  const exactNorm = collapseWs(opts.anchor.exact);
  const direct = opts.selectorMatches ?? [];
  if (direct.length === 1 && exactNorm && collapseWs(direct[0].text).includes(exactNorm)) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: true,
      status: 'selector_intact',
      originalSelector: opts.originalSelector,
      resolvedSelector: opts.originalSelector,
      confidence: 100,
      matchedText: direct[0].text.slice(0, 160),
      candidateCount: 1,
      matchedBy: 'selector',
    };
  }

  if (!exactNorm) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: true,
      status: 'unresolved',
      originalSelector: opts.originalSelector,
      resolvedSelector: null,
      confidence: 0,
      matchedText: null,
      candidateCount: 0,
      matchedBy: 'none',
    };
  }

  const prefixTail = collapseWs(opts.anchor.prefix ?? '').slice(-28);
  const suffixHead = collapseWs(opts.anchor.suffix ?? '').slice(0, 28);
  const normalizedBlocks = opts.candidates.map((c) => ({
    selector: c.selector,
    text: collapseWs(c.text),
  }));

  const scored: Array<{ selector: string; text: string; score: number }> = [];
  for (let i = 0; i < normalizedBlocks.length; i++) {
    const cur = normalizedBlocks[i];
    if (!cur.text.includes(exactNorm)) continue;
    const prev = i > 0 ? normalizedBlocks[i - 1].text : '';
    const next = i + 1 < normalizedBlocks.length ? normalizedBlocks[i + 1].text : '';
    let score = 60;
    if (prefixTail && `${prev} ${cur.text}`.includes(prefixTail)) score += 20;
    if (suffixHead && `${cur.text} ${next}`.includes(suffixHead)) score += 20;
    scored.push({ selector: cur.selector, text: cur.text, score });
  }

  if (scored.length === 0) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: true,
      status: 'unresolved',
      originalSelector: opts.originalSelector,
      resolvedSelector: null,
      confidence: 0,
      matchedText: null,
      candidateCount: 0,
      matchedBy: 'none',
    };
  }

  scored.sort((a, b) => b.score - a.score);
  const best = scored[0];
  const tied = scored.length > 1 && scored[1].score === best.score;

  if (tied) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: true,
      status: 'ambiguous',
      originalSelector: opts.originalSelector,
      resolvedSelector: best.selector,
      confidence: Math.min(best.score, 75),
      matchedText: best.text.slice(0, 160),
      candidateCount: scored.length,
      matchedBy: 'exact_with_context',
    };
  }

  return {
    sourceUrl: opts.sourceUrl,
    activePageUrl: opts.activePageUrl,
    boundToActivePage: true,
    status: 'reanchored',
    originalSelector: opts.originalSelector,
    resolvedSelector: best.selector,
    confidence: best.score,
    matchedText: best.text.slice(0, 160),
    candidateCount: scored.length,
    matchedBy: best.score > 60 ? 'exact_with_context' : 'exact_unique',
  };
}

/** Choose which DOM selector to highlight and compare for a resolved mark
 *  (OT-23.07):
 *  - `selector_intact`: highlight the original selector (exact single match).
 *  - `reanchored`: highlight `reanchor.resolvedSelector` — NEVER the shifted
 *    `originalSelector` even if it still happens to match an unrelated element!
 *  - `ambiguous` / `unresolved` / `stale_source_mismatch`: return `null` so an
 *    unrelated `matchedEls[0]` is NEVER falsely highlighted. */
export function selectHighlightSelector(reanchor: ReanchorResult): string | null {
  if (!reanchor.boundToActivePage) return null;
  if (reanchor.status === 'selector_intact') return reanchor.originalSelector;
  if (reanchor.status === 'reanchored' && reanchor.resolvedSelector) {
    return reanchor.resolvedSelector;
  }
  return null;
}

// ── OT-23.08: Per-URL unresolved state registry across a workspace ───────────

/** Record which annotations on `url` are currently unresolved (and clear any
 *  that resolved), keeping other URLs' unresolved state intact so the grouped
 *  Unresolved rail can display marks across multiple domains simultaneously. */
export function updateWorkspaceUnresolvedState(
  prev: ReadonlyMap<string, Set<string>>,
  url: string,
  unresolvedIdsOnUrl: readonly string[],
): Map<string, Set<string>> {
  const next = new Map<string, Set<string>>();
  for (const [u, ids] of prev.entries()) {
    if (u !== url) next.set(u, new Set(ids));
  }
  if (unresolvedIdsOnUrl.length > 0) {
    next.set(url, new Set(unresolvedIdsOnUrl));
  }
  return next;
}

/** Flatten all unresolved annotation IDs recorded across every URL in a workspace. */
export function collectWorkspaceUnresolvedIds(byUrl: ReadonlyMap<string, Set<string>>): Set<string> {
  const out = new Set<string>();
  for (const ids of byUrl.values()) {
    for (const id of ids) out.add(id);
  }
  return out;
}

// ── OT-23.08: Group unresolved annotations by source domain ──────────────────

export interface DomainUnresolvedGroup {
  domain: string;
  count: number;
  annotations: BrowserAnnotation[];
}

export function domainOfUrl(url: string): string {
  try {
    return new URL(url.trim()).hostname.toLowerCase() || 'unknown';
  } catch {
    return 'unknown';
  }
}

/** Group unresolved annotations by normalized source domain (OT-23.08).
 *  `unresolvedIds` identifies which annotation IDs could not be resolved on
 *  their bound source page. */
export function groupUnresolvedByDomain(
  annotations: readonly BrowserAnnotation[],
  unresolvedIds: ReadonlySet<string>,
): DomainUnresolvedGroup[] {
  const byDomain = new Map<string, BrowserAnnotation[]>();
  for (const ann of annotations) {
    if (!unresolvedIds.has(ann.id)) continue;
    const domain = domainOfUrl(ann.url);
    const list = byDomain.get(domain) ?? [];
    list.push(ann);
    byDomain.set(domain, list);
  }
  return Array.from(byDomain.entries())
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([domain, list]) => ({
      domain,
      count: list.length,
      annotations: list,
    }));
}

// ── OT-23.09: Export selected marks to a single referenced Vault note ────────

export interface VaultMarksExport {
  title: string;
  markdown: string;
  exportedCount: number;
  excludedStaleCount: number;
  sources: string[];
}

/** Synthesize a single referenced Vault Markdown note from selected marks
 *  with immutable provenance citations (OT-23.09). When `activePageUrl` is
 *  supplied and `allowCrossPage` is false, stale selections from other pages
 *  are excluded so source attribution stays strictly bound. */
export function buildVaultNoteFromSelectedMarks(opts: {
  noteTitle: string;
  selectedIds: readonly string[];
  annotations: readonly BrowserAnnotation[];
  activePageUrl?: string;
  allowCrossPage?: boolean;
  provenanceMap?: ReadonlyMap<string, SourceProvenance>;
  exportedAt?: string;
}): VaultMarksExport {
  const selectedSet = new Set(opts.selectedIds);
  const chosen: BrowserAnnotation[] = [];
  let excludedStaleCount = 0;

  for (const ann of opts.annotations) {
    if (!selectedSet.has(ann.id)) continue;
    if (opts.activePageUrl && !opts.allowCrossPage && ann.url !== opts.activePageUrl) {
      excludedStaleCount += 1;
      continue;
    }
    chosen.push(ann);
  }

  const exportedAt = opts.exportedAt || new Date().toISOString();
  const sources = Array.from(new Set(chosen.map((a) => a.url)));
  const title = opts.noteTitle.trim() || 'Browser Research Marks';

  const lines: string[] = [
    '---',
    `title: "${title.replace(/"/g, '\\"')}"`,
    `exported_at: "${exportedAt}"`,
    `mark_count: ${chosen.length}`,
    'sources:',
    ...sources.map((u) => `  - "${u.replace(/"/g, '\\"')}"`),
    '---',
    '',
    `# ${title}`,
    '',
  ];

  chosen.forEach((ann, index) => {
    const prov = opts.provenanceMap?.get(ann.id) ?? readAnnotationProvenance(ann);
    lines.push(`## Mark ${index + 1} · ${prov.title || ann.url}`);
    lines.push('');
    lines.push(`- **Source:** [${ann.url}](${ann.url})`);
    lines.push(`- **Captured:** ${prov.fetched_at} · \`#${shortDigest(prov.content_sha256, 12)}\``);
    lines.push(`- **Selector:** \`${ann.selector}\``);
    lines.push('');
    const quote = (ann.text || ann.excerpt || '').trim();
    if (quote) {
      for (const qLine of quote.split('\n')) {
        lines.push(`> ${qLine}`);
      }
      lines.push('');
    }
    if (ann.comment.trim()) {
      lines.push(`**Note:** ${ann.comment.trim()}`);
      lines.push('');
    }
  });

  return {
    title,
    markdown: lines.join('\n').trimEnd() + '\n',
    exportedCount: chosen.length,
    excludedStaleCount,
    sources,
  };
}

// ── OT-23.18: Frame provenance for annotated elements ────────────────────────

export interface FrameContextInfo {
  isInFrame: boolean;
  frameSelector: string | null;
  frameUrl: string | null;
  frameName: string | null;
  crossOrigin: boolean;
  inaccessible?: boolean;
  depth: number;
  label: string;
}

export interface StoredFrameMetadata {
  frameUrl?: string;
  frameName?: string;
  inaccessible?: boolean;
}

const frameMetaKey = (workspaceId: string) => `otto_browser_frame_meta_v1:${workspaceId}`;

function readFrameMetaMap(workspaceId: string): Record<string, StoredFrameMetadata> {
  if (!workspaceId || typeof localStorage === 'undefined') return {};
  try {
    const raw = localStorage.getItem(frameMetaKey(workspaceId));
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? parsed : {};
  } catch {
    return {};
  }
}

export function saveAnnotationFrameMeta(
  workspaceId: string,
  annotationId: string,
  meta: StoredFrameMetadata,
): void {
  if (!workspaceId || !annotationId || typeof localStorage === 'undefined') return;
  if (!meta.frameUrl && !meta.frameName && !meta.inaccessible) return;
  try {
    const map = readFrameMetaMap(workspaceId);
    map[annotationId] = {
      ...(meta.frameUrl ? { frameUrl: meta.frameUrl } : {}),
      ...(meta.frameName ? { frameName: meta.frameName } : {}),
      ...(meta.inaccessible ? { inaccessible: true } : {}),
    };
    localStorage.setItem(frameMetaKey(workspaceId), JSON.stringify(map));
  } catch {
    /* ignore quota/private mode */
  }
}

export function loadAnnotationFrameMeta(
  workspaceId: string,
  annotationId: string,
): StoredFrameMetadata | null {
  if (!workspaceId || !annotationId) return null;
  const map = readFrameMetaMap(workspaceId);
  return map[annotationId] ?? null;
}

export function removeAnnotationFrameMeta(workspaceId: string, annotationId: string): void {
  if (!workspaceId || !annotationId || typeof localStorage === 'undefined') return;
  try {
    const map = readFrameMetaMap(workspaceId);
    if (annotationId in map) {
      delete map[annotationId];
      localStorage.setItem(frameMetaKey(workspaceId), JSON.stringify(map));
    }
  } catch {
    /* ignore */
  }
}

/** Detect whether an annotated element lives inside an `<iframe>`/`<frame>`
 *  from its selector (`iframe#x >>> ...`) or captured frame metadata (OT-23.18). */
export function detectFrameContext(opts: {
  selector: string;
  pageUrl: string;
  frameUrl?: string | null;
  frameName?: string | null;
  inaccessible?: boolean;
}): FrameContextInfo {
  const trimmed = opts.selector.trim();
  const parts = trimmed
    .split('>>>')
    .map((p) => p.trim())
    .filter(Boolean);
  const selectorInFrame =
    parts.length > 1 || /^iframe\b/i.test(trimmed) || /\biframe(?:\s|>)/i.test(trimmed);
  // Extract optional frame src/name embedded in selector e.g. iframe[name="widget"] or iframe[src="https://..."]
  const srcFromSel = /iframe[^\]]*\[src="([^"]+)"\]/i.exec(trimmed)?.[1] ?? null;
  const nameFromSel = /iframe[^\]]*\[name="([^"]+)"\]/i.exec(trimmed)?.[1] ?? null;
  const frameUrl = opts.frameUrl?.trim() || srcFromSel || null;
  const frameName = opts.frameName?.trim() || nameFromSel || null;
  const isInFrame = selectorInFrame || !!frameUrl || !!opts.inaccessible;
  const depth = parts.length > 1 ? parts.length - 1 : isInFrame ? 1 : 0;
  const frameSelector = parts.length > 1 ? parts.slice(0, -1).join(' >>> ') : selectorInFrame ? 'iframe' : null;
  const pageHost = domainOfUrl(opts.pageUrl);
  const frameHost = frameUrl ? domainOfUrl(frameUrl) : '';
  const crossOrigin = !!frameHost && pageHost !== 'unknown' && frameHost !== 'unknown' && pageHost !== frameHost;

  const label = !isInFrame
    ? ''
    : opts.inaccessible
      ? `Inaccessible cross-origin frame${frameHost ? ` (${frameHost})` : ''}`
      : crossOrigin
        ? `In cross-origin frame (${frameHost})`
        : frameName
          ? `In frame “${frameName}”`
          : frameSelector
            ? `In frame (${frameSelector})`
            : 'In frame';

  return {
    isInFrame,
    frameSelector,
    frameUrl,
    frameName,
    crossOrigin,
    ...(opts.inaccessible ? { inaccessible: true } : {}),
    depth,
    label,
  };
}

// ── OT-23.26: Notify when saved DOM annotation matches multiple elements ─────

export interface SelectorMultiMatchReport {
  sourceUrl: string;
  activePageUrl: string;
  boundToActivePage: boolean;
  selector: string;
  matchCount: number;
  ambiguousMultiMatch: boolean;
  previews: string[];
  notification: string | null;
}

/** Evaluate whether a saved DOM annotation selector now matches multiple
 *  elements on the active page (OT-23.26). Accepts an optional exact
 *  `totalMatchCount` separately from bounded `matchedTexts` previews so e.g.
 *  7 live matches with 6 previews still reports 7 matches. */
export function evaluateSelectorMultiMatch(opts: {
  sourceUrl: string;
  activePageUrl: string;
  selector: string;
  matchedTexts: readonly string[];
  totalMatchCount?: number;
}): SelectorMultiMatchReport {
  if (opts.sourceUrl.trim() !== opts.activePageUrl.trim()) {
    return {
      sourceUrl: opts.sourceUrl,
      activePageUrl: opts.activePageUrl,
      boundToActivePage: false,
      selector: opts.selector,
      matchCount: 0,
      ambiguousMultiMatch: false,
      previews: [],
      notification: null,
    };
  }
  const matchCount =
    typeof opts.totalMatchCount === 'number' && Number.isFinite(opts.totalMatchCount)
      ? Math.max(Math.floor(opts.totalMatchCount), opts.matchedTexts.length)
      : opts.matchedTexts.length;
  const ambiguousMultiMatch = matchCount > 1;
  const previews = opts.matchedTexts.slice(0, 6).map((t) => collapseWs(t).slice(0, 140));
  const notification = ambiguousMultiMatch
    ? `Saved mark selector “${opts.selector}” now matches ${matchCount} elements on ${opts.activePageUrl}. Review or re-anchor to disambiguate.`
    : null;
  return {
    sourceUrl: opts.sourceUrl,
    activePageUrl: opts.activePageUrl,
    boundToActivePage: true,
    selector: opts.selector,
    matchCount,
    ambiguousMultiMatch,
    previews,
    notification,
  };
}
