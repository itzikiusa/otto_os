// Large-file streaming match previews (OT-16.18), stable search result ordering
// during refresh (OT-16.19), one-shot dependency tree exclusion (OT-16.20), and
// multi-file regex capture-group replace preview (OT-16.21).
// Pure TypeScript (no Svelte runes) so both the IDE search UI and `node --test` share it.

import { extractChangedRegions, type FileDiffPreview } from './ideTextEdits.ts';
import { threeWayMergeLines, type ThreeWayMergeResult } from '../store/ideConflictMerge.ts';

// ── OT-16.18: Stream large file previews around search matches ──────────────

export interface LargeFileChunkSource {
  path: string;
  totalLines: number;
  totalBytes: number;
  /** Async or sync line-range reader (`startLine` and `endLine` are 1-based inclusive). */
  readLineSlice: (startLine: number, endLine: number) => Promise<string[]> | string[];
}

export interface StreamedPreviewLine {
  lineNumber: number;
  text: string;
  isMatchLine: boolean;
  /** Highlight span within `text` (`0`-based columns) when `isMatchLine` is true. */
  highlightStart: number | null;
  highlightEnd: number | null;
  truncatedPrefix: boolean;
  truncatedSuffix: boolean;
}

export interface LargeFileMatchPreview {
  path: string;
  matchLine: number;
  matchColumn: number;
  matchLength: number;
  windowStartLine: number;
  windowEndLine: number;
  totalLines: number;
  totalBytes: number;
  canExpandAbove: boolean;
  canExpandBelow: boolean;
  linesLoaded: number;
  lines: StreamedPreviewLine[];
}

const DEFAULT_MAX_PREVIEW_LINE_CHARS = 220;

function sliceLongLineAroundMatch(
  raw: string,
  col1Based: number,
  matchLen: number,
  maxChars: number,
): {
  text: string;
  highlightStart: number;
  highlightEnd: number;
  truncatedPrefix: boolean;
  truncatedSuffix: boolean;
} {
  const start0 = Math.max(0, col1Based - 1);
  const end0 = Math.min(raw.length, start0 + Math.max(1, matchLen));
  if (raw.length <= maxChars) {
    return {
      text: raw,
      highlightStart: start0,
      highlightEnd: end0,
      truncatedPrefix: false,
      truncatedSuffix: false,
    };
  }
  const leadBudget = Math.floor((maxChars - Math.min(maxChars, end0 - start0)) / 2);
  const winStart = Math.max(0, start0 - leadBudget);
  const winEnd = Math.min(raw.length, winStart + maxChars);
  const slice = raw.slice(winStart, winEnd);
  return {
    text: slice,
    highlightStart: Math.max(0, start0 - winStart),
    highlightEnd: Math.min(slice.length, end0 - winStart),
    truncatedPrefix: winStart > 0,
    truncatedSuffix: winEnd < raw.length,
  };
}

export interface BoundedFileLineRange {
  startLine: number;
  endLine: number;
  totalLines: number;
  totalBytes: number;
  lines: string[];
}

/**
 * Create a bounded line-range `LargeFileChunkSource` backed by a server range endpoint
 * (e.g. `GET /ide/fs/file-range`) so unopened or truncated large files NEVER trigger a
 * whole-file download (OT-16.18).
 */
export function createBoundedRangeChunkSource(
  path: string,
  fetchRange: (startLine: number, endLine: number) => Promise<BoundedFileLineRange | null>,
): LargeFileChunkSource {
  const source: LargeFileChunkSource = {
    path,
    totalLines: 0,
    totalBytes: 0,
    async readLineSlice(startLine: number, endLine: number): Promise<string[]> {
      const res = await fetchRange(Math.max(1, startLine), Math.max(1, endLine));
      if (!res) return [];
      if (res.totalLines > 0) source.totalLines = res.totalLines;
      if (res.totalBytes >= 0) source.totalBytes = res.totalBytes;
      return res.lines;
    },
  };
  return source;
}

/**
 * Stream ONLY a bounded line window around `(matchLine, matchColumn)` from a
 * large file without loading the full file into memory/DOM.
 */
export async function streamLargeFileMatchPreview(opts: {
  source: LargeFileChunkSource;
  matchLine: number;
  matchColumn: number;
  matchLength: number;
  beforeLines?: number;
  afterLines?: number;
  maxLineChars?: number;
}): Promise<LargeFileMatchPreview> {
  const before = Math.max(0, opts.beforeLines ?? 4);
  const after = Math.max(0, opts.afterLines ?? 4);
  const maxChars = Math.max(40, opts.maxLineChars ?? DEFAULT_MAX_PREVIEW_LINE_CHARS);
  const windowStartLine = Math.max(1, opts.matchLine - before);
  // When `totalLines` is not known yet (lazy bounded range reader), request the exact window
  // `[matchLine - before .. matchLine + after]` and read the authoritative `totalLines` afterward.
  const requestedEndLine =
    opts.source.totalLines > 0
      ? Math.min(opts.source.totalLines, opts.matchLine + after)
      : opts.matchLine + after;
  const rawSlice = await opts.source.readLineSlice(windowStartLine, requestedEndLine);
  const totalLines =
    opts.source.totalLines > 0
      ? opts.source.totalLines
      : Math.max(windowStartLine + rawSlice.length - 1, 0);
  const windowEndLine =
    rawSlice.length > 0
      ? windowStartLine + rawSlice.length - 1
      : Math.min(Math.max(1, totalLines), requestedEndLine);

  const lines: StreamedPreviewLine[] = rawSlice.map((raw, i) => {
    const lineNumber = windowStartLine + i;
    const isMatchLine = lineNumber === opts.matchLine;
    if (isMatchLine) {
      const sliced = sliceLongLineAroundMatch(raw, opts.matchColumn, opts.matchLength, maxChars);
      return {
        lineNumber,
        text: sliced.text,
        isMatchLine: true,
        highlightStart: sliced.highlightStart,
        highlightEnd: sliced.highlightEnd,
        truncatedPrefix: sliced.truncatedPrefix,
        truncatedSuffix: sliced.truncatedSuffix,
      };
    }
    const truncatedSuffix = raw.length > maxChars;
    return {
      lineNumber,
      text: truncatedSuffix ? raw.slice(0, maxChars) : raw,
      isMatchLine: false,
      highlightStart: null,
      highlightEnd: null,
      truncatedPrefix: false,
      truncatedSuffix,
    };
  });

  return {
    path: opts.source.path,
    matchLine: opts.matchLine,
    matchColumn: opts.matchColumn,
    matchLength: opts.matchLength,
    windowStartLine,
    windowEndLine,
    totalLines,
    totalBytes: opts.source.totalBytes,
    canExpandAbove: windowStartLine > 1,
    canExpandBelow: totalLines > 0 && windowEndLine < totalLines,
    linesLoaded: lines.length,
    lines,
  };
}

/** Expand an existing large-file match preview upward or downward by `extraLines`. */
export async function expandMatchPreviewWindow(
  preview: LargeFileMatchPreview,
  source: LargeFileChunkSource,
  direction: 'above' | 'below',
  extraLines = 8,
): Promise<LargeFileMatchPreview> {
  const before =
    preview.matchLine - preview.windowStartLine + (direction === 'above' ? extraLines : 0);
  const after =
    preview.windowEndLine - preview.matchLine + (direction === 'below' ? extraLines : 0);
  return streamLargeFileMatchPreview({
    source,
    matchLine: preview.matchLine,
    matchColumn: preview.matchColumn,
    matchLength: preview.matchLength,
    beforeLines: before,
    afterLines: after,
  });
}

// ── OT-16.19: Give search results a stable ordering during refresh ──────────

export interface SearchResultMatch {
  path: string;
  line: number;
  column: number;
  matchText: string;
  linePreview: string;
  score?: number;
}

export interface StabilizedSearchItem extends SearchResultMatch {
  stableKey: string;
  refreshState: 'retained' | 'updated' | 'added';
  orderRank: number;
}

export interface StableSearchRefreshResult {
  items: StabilizedSearchItem[];
  activeSelectionKey: string | null;
  retainedCount: number;
  addedCount: number;
  updatedCount: number;
  removedCount: number;
}

export function stableSearchMatchKey(m: Pick<SearchResultMatch, 'path' | 'line' | 'column' | 'matchText'>): string {
  return `${m.path.replace(/\\/g, '/')}::${m.line}:${m.column}::${m.matchText}`;
}

export function canonicalSearchComparator(a: SearchResultMatch, b: SearchResultMatch): number {
  const pathDiff = a.path.localeCompare(b.path);
  if (pathDiff !== 0) return pathDiff;
  if (a.line !== b.line) return a.line - b.line;
  if (a.column !== b.column) return a.column - b.column;
  return a.matchText.localeCompare(b.matchText);
}

/**
 * Reconcile incoming refreshed search results against the previously displayed
 * list so retained items keep their deterministic order and active selection
 * never jumps randomly mid-refresh.
 */
export function reconcileStableSearchResults(opts: {
  previous: readonly StabilizedSearchItem[];
  incoming: readonly SearchResultMatch[];
  activeSelectionKey?: string | null;
}): StableSearchRefreshResult {
  const prevRank = new Map<string, { rank: number; linePreview: string }>();
  for (let i = 0; i < opts.previous.length; i++) {
    prevRank.set(opts.previous[i].stableKey, {
      rank: i,
      linePreview: opts.previous[i].linePreview,
    });
  }

  // Deduplicate incoming matches deterministically.
  const deduped = new Map<string, SearchResultMatch>();
  for (const m of opts.incoming) {
    const key = stableSearchMatchKey(m);
    if (!deduped.has(key)) deduped.set(key, m);
  }

  const retained: Array<{ match: SearchResultMatch; key: string; rank: number; updated: boolean }> = [];
  const added: Array<{ match: SearchResultMatch; key: string }> = [];

  for (const [key, match] of deduped.entries()) {
    const prev = prevRank.get(key);
    if (prev) {
      retained.push({
        match,
        key,
        rank: prev.rank,
        updated: prev.linePreview !== match.linePreview,
      });
    } else {
      added.push({ match, key });
    }
  }

  // Retained items preserve their prior slot order; newly added items sort canonically.
  retained.sort((a, b) => a.rank - b.rank || canonicalSearchComparator(a.match, b.match));
  added.sort((a, b) => canonicalSearchComparator(a.match, b.match));

  const items: StabilizedSearchItem[] = [];
  let updatedCount = 0;
  for (const r of retained) {
    if (r.updated) updatedCount++;
    items.push({
      ...r.match,
      stableKey: r.key,
      refreshState: r.updated ? 'updated' : 'retained',
      orderRank: items.length,
    });
  }
  for (const a of added) {
    items.push({
      ...a.match,
      stableKey: a.key,
      refreshState: 'added',
      orderRank: items.length,
    });
  }

  const removedCount = Math.max(0, opts.previous.length - retained.length);
  let activeSelectionKey = opts.activeSelectionKey ?? null;
  if (activeSelectionKey && !deduped.has(activeSelectionKey)) {
    // Keep cursor anchored near the removed item's former index if possible.
    const oldInfo = prevRank.get(activeSelectionKey);
    if (items.length === 0) {
      activeSelectionKey = null;
    } else if (oldInfo) {
      const clamped = Math.min(items.length - 1, oldInfo.rank);
      activeSelectionKey = items[clamped].stableKey;
    } else {
      activeSelectionKey = items[0].stableKey;
    }
  }

  return {
    items,
    activeSelectionKey,
    retainedCount: retained.length - updatedCount,
    addedCount: added.length,
    updatedCount,
    removedCount,
  };
}

// ── OT-16.20: Let users exclude dependency trees for a single search ────────

export const DEFAULT_DEPENDENCY_TREE_PATTERNS: readonly string[] = [
  'node_modules',
  'target',
  'vendor',
  '.venv',
  'venv',
  'dist',
  'build',
  '.gradle',
  'Pods',
  '.next',
  '.nuxt',
  'coverage',
];

export interface SavedSearchSettings {
  excludePatterns: readonly string[];
  caseSensitive: boolean;
  regex: boolean;
}

export interface OneShotSearchExcludeConfig {
  /** Strictly scoped to a single search invocation — never written to saved settings. */
  oneShotOnly: true;
  excludeDependencyTrees: boolean;
  patterns: readonly string[];
}

export interface FilteredSearchOutput<T extends { path: string }> {
  kept: T[];
  excludedCount: number;
  excludedByTree: Record<string, number>;
  savedSettingsUnchanged: true;
}

export function createOneShotSearchExclude(
  excludeDependencyTrees: boolean,
  extraPatterns: readonly string[] = [],
): OneShotSearchExcludeConfig {
  const merged = new Set<string>(excludeDependencyTrees ? DEFAULT_DEPENDENCY_TREE_PATTERNS : []);
  for (const p of extraPatterns) {
    const clean = p.trim().replace(/^\/+|\/+$/g, '');
    if (clean) merged.add(clean);
  }
  return {
    oneShotOnly: true,
    excludeDependencyTrees,
    patterns: [...merged],
  };
}

function matchedDependencySegment(path: string, patterns: readonly string[]): string | null {
  const segments = path.replace(/\\/g, '/').split('/').filter(Boolean);
  for (const pat of patterns) {
    if (segments.includes(pat)) return pat;
  }
  return null;
}

/**
 * Filter matches for a single search run using a one-shot dependency-tree exclusion
 * config without modifying the user's persisted `savedSettings`.
 */
export function applyOneShotDependencyExclude<T extends { path: string }>(
  matches: readonly T[],
  savedSettings: SavedSearchSettings,
  oneShot: OneShotSearchExcludeConfig,
): FilteredSearchOutput<T> {
  const activePatterns = [...savedSettings.excludePatterns, ...oneShot.patterns];
  const kept: T[] = [];
  const excludedByTree: Record<string, number> = {};
  let excludedCount = 0;

  for (const m of matches) {
    const hit = matchedDependencySegment(m.path, activePatterns);
    if (hit) {
      excludedCount++;
      excludedByTree[hit] = (excludedByTree[hit] ?? 0) + 1;
    } else {
      kept.push(m);
    }
  }

  return {
    kept,
    excludedCount,
    excludedByTree,
    savedSettingsUnchanged: true,
  };
}

// ── OT-16.21: Preview replacement captures across all matched files ─────────

export interface ReplaceTargetFile {
  path: string;
  content: string;
  /** Original base content before unsaved edits, if open and dirty. */
  baseContent?: string;
  /** Current disk content if externally modified since opening. */
  externalDiskContent?: string;
  dirty?: boolean;
}

export interface CaptureMatchPreview {
  id: string;
  line: number;
  column: number;
  originalMatch: string;
  expandedReplacement: string;
  numberedGroups: string[];
  namedGroups: Record<string, string>;
  included: boolean;
}

export interface FileCaptureReplacePreview {
  path: string;
  beforeText: string;
  afterText: string;
  matches: CaptureMatchPreview[];
  diff: FileDiffPreview;
  hasUnsavedEdits: boolean;
  externalConflict: ThreeWayMergeResult | null;
  blockedByConflict: boolean;
}

export interface MultiFileCaptureReplacePlan {
  pattern: string;
  flags: string;
  replacementTemplate: string;
  files: FileCaptureReplacePreview[];
  totalMatches: number;
  conflictingFiles: number;
  invalidRegexError: string | null;
}

function lineColAtOffset(text: string, offset: number): { line: number; column: number } {
  let line = 1;
  let lastNl = -1;
  for (let i = 0; i < offset && i < text.length; i++) {
    if (text.charCodeAt(i) === 10) {
      line++;
      lastNl = i;
    }
  }
  return { line, column: offset - lastNl };
}

function normalizeDaemonRegexForPreview(pattern: string): string {
  // Rust `regex` accepts `(?P<name>...)` named groups; normalize to JS `(?<name>...)` for preview parity.
  return pattern.replace(/\(\?P<([A-Za-z_]\w*)>/g, '(?<$1>');
}

function expandReplacementTemplate(
  template: string,
  fullMatch: string,
  numbered: readonly string[],
  named: Record<string, string>,
  fullText: string,
  offset: number,
): string {
  // Matches both Rust `regex::Captures::expand` (`$$`, `$0`, `${0}`, `$1`, `${1}`, `${name}`, `$name`)
  // and JS replacement syntax (`$&`, `$<name>`, `` $` ``, `$'`).
  return template.replace(
    /\$(?:\$|&|`|'|<([^>]+)>|\{(\d+)\}|\{([A-Za-z_]\w*)\}|(\d+)|([A-Za-z_]\w*))/g,
    (
      token,
      angleName: string | undefined,
      bracedNum: string | undefined,
      bracedName: string | undefined,
      plainNum: string | undefined,
      plainName: string | undefined,
    ) => {
      if (token === '$$') return '$';
      if (token === '$&') return fullMatch;
      if (token === '$`') return fullText.slice(0, offset);
      if (token === "$'") return fullText.slice(offset + fullMatch.length);
      const name = angleName ?? bracedName ?? plainName;
      if (name !== undefined) return named[name] ?? '';
      const numStr = bracedNum ?? plainNum;
      if (numStr !== undefined) {
        const n = Number(numStr);
        if (n === 0) return fullMatch;
        const idx = n - 1;
        return idx >= 0 && idx < numbered.length ? (numbered[idx] ?? '') : '';
      }
      return token;
    },
  );
}

/**
 * Preview regex/capture-group replacements across all matched files before
 * writing anything, surfacing numbered & named capture expansions and detecting
 * external edit conflicts.
 */
export function buildCaptureReplacePreview(opts: {
  pattern: string;
  flags?: string;
  replacementTemplate: string;
  files: readonly ReplaceTargetFile[];
}): MultiFileCaptureReplacePlan {
  const baseFlags = opts.flags ?? 'g';
  const effectiveFlags = baseFlags.includes('g') ? baseFlags : `${baseFlags}g`;
  let regex: RegExp;
  try {
    regex = new RegExp(normalizeDaemonRegexForPreview(opts.pattern), effectiveFlags);
  } catch (e) {
    return {
      pattern: opts.pattern,
      flags: effectiveFlags,
      replacementTemplate: opts.replacementTemplate,
      files: [],
      totalMatches: 0,
      conflictingFiles: 0,
      invalidRegexError: e instanceof Error ? e.message : 'Invalid regular expression',
    };
  }

  const previews: FileCaptureReplacePreview[] = [];
  let totalMatches = 0;
  let conflictingFiles = 0;

  for (const file of opts.files) {
    regex.lastIndex = 0;
    const matches: CaptureMatchPreview[] = [];
    const spans: Array<{ start: number; end: number; expanded: string }> = [];
    let m: RegExpExecArray | null;
    let seq = 0;

    while ((m = regex.exec(file.content)) !== null) {
      if (m[0].length === 0) {
        regex.lastIndex += 1;
        continue;
      }
      const numbered = m.slice(1).map((g) => g ?? '');
      const named: Record<string, string> = {};
      if (m.groups) {
        for (const [k, v] of Object.entries(m.groups)) named[k] = v ?? '';
      }
      const expanded = expandReplacementTemplate(
        opts.replacementTemplate,
        m[0],
        numbered,
        named,
        file.content,
        m.index,
      );
      const pos = lineColAtOffset(file.content, m.index);
      matches.push({
        id: `${file.path}#${++seq}`,
        line: pos.line,
        column: pos.column,
        originalMatch: m[0],
        expandedReplacement: expanded,
        numberedGroups: numbered,
        namedGroups: named,
        included: true,
      });
      spans.push({ start: m.index, end: m.index + m[0].length, expanded });
    }

    if (matches.length === 0) continue;
    totalMatches += matches.length;

    let afterText = '';
    let cursor = 0;
    for (const s of spans) {
      afterText += file.content.slice(cursor, s.start) + s.expanded;
      cursor = s.end;
    }
    afterText += file.content.slice(cursor);

    let externalConflict: ThreeWayMergeResult | null = null;
    let blockedByConflict = false;
    if (
      file.baseContent !== undefined &&
      file.externalDiskContent !== undefined &&
      file.externalDiskContent !== file.baseContent
    ) {
      externalConflict = threeWayMergeLines(file.baseContent, afterText, file.externalDiskContent, 'External edit');
      blockedByConflict = externalConflict.kind === 'conflict';
      if (blockedByConflict) conflictingFiles++;
    }

    const diff = extractChangedRegions(
      file.content.replace(/\r\n?/g, '\n'),
      afterText.replace(/\r\n?/g, '\n'),
    );

    previews.push({
      path: file.path,
      beforeText: file.content,
      afterText,
      matches,
      diff,
      hasUnsavedEdits: Boolean(file.dirty),
      externalConflict,
      blockedByConflict,
    });
  }

  return {
    pattern: opts.pattern,
    flags: effectiveFlags,
    replacementTemplate: opts.replacementTemplate,
    files: previews,
    totalMatches,
    conflictingFiles,
    invalidRegexError: null,
  };
}

/**
 * Apply the capture-replace preview across non-conflicting (or explicitly approved)
 * files. Cancelling writes nothing and preserves all file contents untouched.
 */
export function applyCaptureReplacePreview(
  plan: MultiFileCaptureReplacePlan,
  opts: {
    excludedFilePaths?: ReadonlySet<string>;
    allowConflictingFiles?: boolean;
    cancelled?: boolean;
  } = {},
): {
  applied: boolean;
  results: Array<{ path: string; nextContent: string; changed: boolean; skippedReason: string | null }>;
} {
  if (opts.cancelled || plan.invalidRegexError) {
    return {
      applied: false,
      results: plan.files.map((f) => ({
        path: f.path,
        nextContent: f.beforeText,
        changed: false,
        skippedReason: opts.cancelled ? 'cancelled' : plan.invalidRegexError,
      })),
    };
  }
  const excluded = opts.excludedFilePaths ?? new Set<string>();
  const results = plan.files.map((f) => {
    if (excluded.has(f.path)) {
      return { path: f.path, nextContent: f.beforeText, changed: false, skippedReason: 'excluded_by_user' };
    }
    if (f.blockedByConflict && !opts.allowConflictingFiles) {
      return { path: f.path, nextContent: f.beforeText, changed: false, skippedReason: 'external_edit_conflict' };
    }
    // When an external edit merged cleanly against base, preserve the external edit too!
    const nextContent =
      f.externalConflict && f.externalConflict.kind === 'clean'
        ? f.externalConflict.mergedText
        : f.afterText;
    return {
      path: f.path,
      nextContent,
      changed: nextContent !== f.beforeText,
      skippedReason: null,
    };
  });

  return {
    applied: results.some((r) => r.changed),
    results,
  };
}

export const CAPTURE_PREVIEW_PAGE_SIZE = 24;

export interface MultiFileCapturePlanPreviewRef {
  path: string;
}

/**
 * Build a paged multi-file capture-group replace plan from daemon replace previews (OT-16.21).
 * Kept in pure `ideSearchEnhanced.ts` so both the IDE bridge and `node --test` share it.
 */
export async function buildMultiFileCapturePlan(opts: {
  query: string;
  replacement: string;
  regex?: boolean;
  wholeWord?: boolean;
  caseSensitive?: boolean;
  previews: readonly MultiFileCapturePlanPreviewRef[];
  loadTarget: (path: string) => Promise<ReplaceTargetFile | null>;
  offset?: number;
  pageSize?: number;
}): Promise<MultiFileCaptureReplacePlan | null> {
  if (opts.previews.length === 0) return null;
  const escapeRe = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const rawPattern = opts.regex ? opts.query : escapeRe(opts.query);
  const pattern = opts.wholeWord ? `\\b(?:${rawPattern})\\b` : rawPattern;
  const replacementTemplate = opts.regex ? opts.replacement : opts.replacement.replace(/\$/g, '$$$$');
  const start = Math.max(0, opts.offset ?? 0);
  const count = opts.pageSize != null ? Math.max(1, opts.pageSize) : CAPTURE_PREVIEW_PAGE_SIZE;
  const slice = opts.previews.slice(start, start + count);
  const files: ReplaceTargetFile[] = [];
  for (const p of slice) {
    const target = await opts.loadTarget(p.path);
    if (target) files.push(target);
  }
  if (files.length === 0) return null;
  return buildCaptureReplacePreview({
    pattern,
    flags: opts.caseSensitive ? 'gm' : 'gim',
    replacementTemplate,
    files,
  });
}

/**
 * Lazily load and merge capture-group previews for any remaining matched files (e.g. file 25+)
 * not yet present in `existingPlan` so every matched file and capture is reachable (OT-16.21).
 */
export async function extendMultiFileCapturePlan(opts: {
  existingPlan: MultiFileCaptureReplacePlan | null | undefined;
  query: string;
  replacement: string;
  regex?: boolean;
  wholeWord?: boolean;
  caseSensitive?: boolean;
  previews: readonly MultiFileCapturePlanPreviewRef[];
  loadTarget: (path: string) => Promise<ReplaceTargetFile | null>;
  maxBatch?: number;
}): Promise<MultiFileCaptureReplacePlan | null> {
  const existing = opts.existingPlan ?? null;
  const alreadyLoaded = new Set((existing?.files ?? []).map((f) => f.path));
  const missing = opts.previews.filter((p) => !alreadyLoaded.has(p.path));
  if (missing.length === 0) return existing;
  const batch = opts.maxBatch != null ? missing.slice(0, Math.max(1, opts.maxBatch)) : missing;
  const extra = await buildMultiFileCapturePlan({
    query: opts.query,
    replacement: opts.replacement,
    regex: opts.regex,
    wholeWord: opts.wholeWord,
    caseSensitive: opts.caseSensitive,
    previews: batch,
    loadTarget: opts.loadTarget,
    offset: 0,
    pageSize: batch.length,
  });
  if (!extra) return existing;
  if (!existing) return extra;
  const mergedFiles = [...existing.files, ...extra.files];
  return {
    ...existing,
    files: mergedFiles,
    totalMatches: existing.totalMatches + extra.totalMatches,
    conflictingFiles: existing.conflictingFiles + extra.conflictingFiles,
  };
}
