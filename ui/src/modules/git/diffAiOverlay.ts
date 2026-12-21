import { getCollator } from '../../lib/intlCache.ts';
// Pure overlay/matching helpers for E-08 (Inline AI Review Overlay in DiffViewer).
// Maps active review draft comments (ReviewComment[]) and persisted findings
// (Finding[]) onto normalized (filePath, line) keys and computes total + per-file
// counts. Free of Svelte/DOM imports so `node --test` can import it directly.

import type { CommentTriage, FileDiff, Finding, FindingSeverity, ReviewComment, ReviewStatus } from '../../lib/api/types';
import type { BadgeTone } from '../../lib/status';

const OVERLAY_KEY_COLLATOR = getCollator();

export type AiOverlaySeverity = ReviewComment['severity'] | FindingSeverity;

export type AiOverlayItem =
  | {
      kind: 'comment';
      id: string;
      key: string;
      path: string;
      line: number | null;
      severity: ReviewComment['severity'];
      title: string | null;
      body: string;
      comment: ReviewComment;
    }
  | {
      kind: 'finding';
      id: string;
      key: string;
      path: string;
      line: number | null;
      lineEnd: number | null;
      severity: FindingSeverity;
      title: string;
      body: string;
      finding: Finding;
    };

export interface AiOverlayIndex {
  /** Total active overlay items mapped to a file path. */
  total: number;
  /** Normalized file path → item count (line-anchored + file-level). */
  byFile: ReadonlyMap<string, number>;
  /** `${normalizedPath}\0${line}` → items anchored to that line. */
  byLine: ReadonlyMap<string, readonly AiOverlayItem[]>;
  /** Normalized file path → file-level items with no line number. */
  fileLevel: ReadonlyMap<string, readonly AiOverlayItem[]>;
}

export interface DiffAiOverlayActions {
  onEditComment?: (comment: ReviewComment, body: string) => Promise<boolean>;
  onPostComment?: (comment: ReviewComment) => Promise<boolean>;
  onDismissItem?: (item: AiOverlayItem) => Promise<boolean>;
  onFixItem?: (item: AiOverlayItem) => Promise<boolean>;
}

export interface DiffAiOverlayData extends DiffAiOverlayActions {
  comments: readonly ReviewComment[];
  findings: readonly Finding[];
  triage?: readonly CommentTriage[];
}

const EMPTY_ITEMS: readonly AiOverlayItem[] = Object.freeze([]);
const ACTIVE_FINDING_STATUSES = new Set<string>(['open', 'accepted']);

/** Normalize a diff/review path so `./src/a.ts`, `/src/a.ts`, `src\\a.ts` match `src/a.ts`. */
export function normalizeOverlayPath(path: string | null | undefined): string {
  if (!path) return '';
  return path.replace(/\\/g, '/').replace(/^(?:\.\/|\/)+/, '').trim();
}

/** Stable map key for `(filePath, line)`. */
export function overlayLineKey(path: string, line: number): string {
  return `${normalizeOverlayPath(path)}\0${line}`;
}

/** True when a draft review comment should appear in the diff AI overlay. */
export function isActiveOverlayComment(c: ReviewComment): boolean {
  if (!normalizeOverlayPath(c.path)) return false;
  return c.state === 'draft' || (c.state === 'approved' && !c.posted);
}

/** True when a persisted finding should appear in the diff AI overlay. */
export function isActiveOverlayFinding(f: Finding): boolean {
  if (!normalizeOverlayPath(f.path)) return false;
  return ACTIVE_FINDING_STATUSES.has(f.status);
}

function normSnippet(text: string): string {
  return text.replace(/\s+/g, ' ').trim().toLowerCase().slice(0, 120);
}

function severityRank(s: AiOverlaySeverity): number {
  switch (s) {
    case 'critical': return 0;
    case 'bug':
    case 'high': return 1;
    case 'warn':
    case 'medium': return 2;
    case 'low': return 3;
    default: return 4;
  }
}

/** Map a review comment or finding severity onto the shared BadgeTone vocabulary. */
export function aiOverlaySeverityTone(severity: AiOverlaySeverity): BadgeTone {
  switch (severity) {
    case 'critical':
    case 'high':
    case 'bug':
      return 'bad';
    case 'medium':
    case 'warn':
      return 'warn';
    case 'low':
      return 'neutral';
    default:
      return 'info';
  }
}

/** Human-readable severity label for the card badge. */
export function aiOverlaySeverityLabel(severity: AiOverlaySeverity): string {
  switch (severity) {
    case 'bug': return 'Bug';
    case 'warn': return 'Warning';
    case 'critical': return 'Critical';
    case 'high': return 'High';
    case 'medium': return 'Medium';
    case 'low': return 'Low';
    default: return 'Info';
  }
}

function findingMatchesCommentText(f: Finding, cBodyNorm: string): boolean {
  if (!cBodyNorm) return false;
  const titleNorm = normSnippet(f.title);
  const bodyNorm = normSnippet(f.body);
  return (
    (bodyNorm !== '' && (cBodyNorm.includes(bodyNorm) || bodyNorm.includes(cBodyNorm))) ||
    (titleNorm !== '' && (cBodyNorm.includes(titleNorm) || titleNorm.includes(cBodyNorm)))
  );
}

/**
 * Resolve each draft comment against explicit review triage links (when
 * available) or promoted-finding location/text matches so linked pairs count
 * once according to the linked finding's CURRENT status (OT-14.29). Unlinked
 * drafts stay independent.
 */
function resolveCommentFindingLinks(
  comments: readonly ReviewComment[],
  findings: readonly Finding[],
  triage?: readonly CommentTriage[],
): {
  resolvedCommentIds: Set<string>;
  representedFindingIds: Set<string>;
} {
  const resolvedCommentIds = new Set<string>();
  const representedFindingIds = new Set<string>();
  const findingById = new Map<string, Finding>();
  const findingsByLoc = new Map<string, Finding[]>();
  for (const f of findings) {
    findingById.set(f.id, f);
    const loc = `${normalizeOverlayPath(f.path)}\0${typeof f.line === 'number' && f.line > 0 ? f.line : ''}`;
    const list = findingsByLoc.get(loc);
    if (list) list.push(f);
    else findingsByLoc.set(loc, [f]);
  }

  const triageByComment = new Map<string, CommentTriage>();
  if (triage) {
    for (const t of triage) triageByComment.set(t.comment_id, t);
  }

  for (const c of comments) {
    if (c.state !== 'draft' && !(c.state === 'approved' && !c.posted)) continue;
    const t = triageByComment.get(c.id);
    if (t?.finding_id) {
      const linked = findingById.get(t.finding_id);
      const effectiveStatus = linked?.status ?? t.finding_status;
      if (effectiveStatus && !ACTIVE_FINDING_STATUSES.has(effectiveStatus)) {
        resolvedCommentIds.add(c.id);
      } else if (linked) {
        representedFindingIds.add(linked.id);
      }
      continue;
    }

    // Fallback when triage links were not loaded/passed: match promoted
    // findings at the exact same normalized (path, line) and text snippet.
    const loc = `${normalizeOverlayPath(c.path)}\0${typeof c.line === 'number' && c.line > 0 ? c.line : ''}`;
    const candidates = findingsByLoc.get(loc);
    if (!candidates || candidates.length === 0) continue;
    const cBodyNorm = normSnippet(c.body);
    const matched = candidates.filter((f) => findingMatchesCommentText(f, cBodyNorm));
    if (matched.length === 0) continue;
    const activeMatch = matched.find((f) => ACTIVE_FINDING_STATUSES.has(f.status));
    if (activeMatch) {
      representedFindingIds.add(activeMatch.id);
    } else {
      // Every linked/promoted finding for this draft is now fixed/verified/dismissed.
      resolvedCommentIds.add(c.id);
    }
  }

  return { resolvedCommentIds, representedFindingIds };
}

/** Build the lookup index from active draft comments and persisted findings.
 *  Uses triage links (or promoted-finding match) so each linked pair counts
 *  once according to the linked finding's current status (OT-14.29). */
export function buildAiOverlayIndex(
  comments: readonly ReviewComment[],
  findings: readonly Finding[],
  triage?: readonly CommentTriage[],
): AiOverlayIndex {
  const byFile = new Map<string, number>();
  const byLine = new Map<string, AiOverlayItem[]>();
  const fileLevel = new Map<string, AiOverlayItem[]>();
  const commentFingerprints = new Map<string, string[]>();
  const { resolvedCommentIds, representedFindingIds } = resolveCommentFindingLinks(comments, findings, triage);
  let total = 0;

  const push = (item: AiOverlayItem): void => {
    total += 1;
    byFile.set(item.path, (byFile.get(item.path) ?? 0) + 1);
    if (item.line !== null && item.line > 0) {
      const k = overlayLineKey(item.path, item.line);
      const list = byLine.get(k);
      if (list) list.push(item);
      else byLine.set(k, [item]);
    } else {
      const list = fileLevel.get(item.path);
      if (list) list.push(item);
      else fileLevel.set(item.path, [item]);
    }
  };

  for (const c of comments) {
    if (!isActiveOverlayComment(c)) continue;
    if (resolvedCommentIds.has(c.id)) continue;
    const path = normalizeOverlayPath(c.path);
    const line = typeof c.line === 'number' && c.line > 0 ? c.line : null;
    push({
      kind: 'comment',
      id: c.id,
      key: `c:${c.id}`,
      path,
      line,
      severity: c.severity,
      title: null,
      body: c.body,
      comment: c,
    });
    const locKey = `${path}\0${line ?? ''}`;
    const bodyNorm = normSnippet(c.body);
    if (bodyNorm) {
      const arr = commentFingerprints.get(locKey);
      if (arr) arr.push(bodyNorm);
      else commentFingerprints.set(locKey, [bodyNorm]);
    }
  }

  for (const f of findings) {
    if (!isActiveOverlayFinding(f)) continue;
    if (representedFindingIds.has(f.id)) continue;
    const path = normalizeOverlayPath(f.path);
    const line = typeof f.line === 'number' && f.line > 0 ? f.line : null;
    const locKey = `${path}\0${line ?? ''}`;
    const existing = commentFingerprints.get(locKey);
    if (existing) {
      const duplicate = existing.some((cText) => findingMatchesCommentText(f, cText));
      if (duplicate) continue;
    }
    push({
      kind: 'finding',
      id: f.id,
      key: `f:${f.id}`,
      path,
      line,
      lineEnd: typeof f.line_end === 'number' && f.line_end > 0 ? f.line_end : null,
      severity: f.severity,
      title: f.title,
      body: f.body,
      finding: f,
    });
  }

  const sortItems = (list: AiOverlayItem[]): void => {
    list.sort((a, b) => severityRank(a.severity) - severityRank(b.severity) || OVERLAY_KEY_COLLATOR.compare(a.key, b.key));
  };
  for (const list of byLine.values()) sortItems(list);
  for (const list of fileLevel.values()) sortItems(list);

  return { total, byFile, byLine, fileLevel };
}

export interface ResolvedFileAiOverlay {
  byNewLine: ReadonlyMap<number, readonly AiOverlayItem[]>;
  byOldLine: ReadonlyMap<number, readonly AiOverlayItem[]>;
}

/**
 * Resolve every line-anchored AI finding/comment for one file to a SINGLE line
 * and side before generating diff rows (OT-14.30).
 * Head-anchored findings prefer an actual new-side line match in `file.hunks`
 * and fall back to an old-side (deleted) line ONLY when that line number does
 * not exist on the new side in `file`. Prevents duplicate cards on replacement
 * rows where old line N and new line N share the same number.
 */
export function resolveFileAiOverlay(
  index: AiOverlayIndex,
  file: Pick<FileDiff, 'path' | 'hunks'>,
): ResolvedFileAiOverlay {
  const byNewLine = new Map<number, readonly AiOverlayItem[]>();
  const byOldLine = new Map<number, readonly AiOverlayItem[]>();
  if (index.total === 0) return { byNewLine, byOldLine };
  const norm = normalizeOverlayPath(file.path);
  if (!norm || (index.byFile.get(norm) ?? 0) === 0) return { byNewLine, byOldLine };

  const newLines = new Set<number>();
  const oldLines = new Set<number>();
  for (const h of file.hunks) {
    for (const l of h.lines) {
      if (l.new_line !== null && l.origin !== 'del') newLines.add(l.new_line);
      if (l.old_line !== null && l.origin !== 'add') oldLines.add(l.old_line);
    }
  }

  const prefix = `${norm}\0`;
  for (const [k, items] of index.byLine) {
    if (!k.startsWith(prefix)) continue;
    const line = Number(k.slice(prefix.length));
    if (!Number.isInteger(line) || line <= 0) continue;
    if (newLines.has(line)) {
      byNewLine.set(line, items);
    } else if (oldLines.has(line)) {
      byOldLine.set(line, items);
    }
  }
  return { byNewLine, byOldLine };
}

/**
 * Build a per-file line matcher that maps each diff row (unified or split) onto
 * its pre-resolved single-side AI overlay items.
 */
export function createFileAiOverlayMatcher(
  index: AiOverlayIndex,
  file: Pick<FileDiff, 'path' | 'hunks'>,
): (newLine: number | null, oldLine: number | null) => readonly AiOverlayItem[] {
  const resolved = resolveFileAiOverlay(index, file);
  if (resolved.byNewLine.size === 0 && resolved.byOldLine.size === 0) return () => EMPTY_ITEMS;
  return (newLine: number | null, oldLine: number | null): readonly AiOverlayItem[] => {
    const newItems = newLine !== null && newLine > 0 ? resolved.byNewLine.get(newLine) : undefined;
    const oldItems = oldLine !== null && oldLine > 0 ? resolved.byOldLine.get(oldLine) : undefined;
    if (newItems && oldItems) {
      const seen = new Set(newItems.map((x) => x.key));
      const merged = [...newItems];
      for (const item of oldItems) if (!seen.has(item.key)) merged.push(item);
      return merged;
    }
    return newItems ?? oldItems ?? EMPTY_ITEMS;
  };
}

/** Return overlay items attached to a diff row. When `file` is provided, resolves
 *  each finding to a single side (new preferred, old only if absent on new side)
 *  so replacement rows never emit duplicate cards. */
export function aiOverlayForLine(
  index: AiOverlayIndex,
  filePath: string,
  newLine: number | null,
  oldLine: number | null = null,
  file?: Pick<FileDiff, 'path' | 'hunks'>,
): readonly AiOverlayItem[] {
  if (index.total === 0) return EMPTY_ITEMS;
  if (file) return createFileAiOverlayMatcher(index, file)(newLine, oldLine);
  const line = newLine ?? oldLine;
  if (line === null || line <= 0) return EMPTY_ITEMS;
  return index.byLine.get(overlayLineKey(filePath, line)) ?? EMPTY_ITEMS;
}

/** Total overlay items (line-anchored + file-level) for one file path. */
export function aiOverlayCountForFile(index: AiOverlayIndex, filePath: string): number {
  if (index.total === 0) return 0;
  return index.byFile.get(normalizeOverlayPath(filePath)) ?? 0;
}

/** File-level overlay items (items with no line anchor) for one file path. */
export function aiOverlayForFile(index: AiOverlayIndex, filePath: string): readonly AiOverlayItem[] {
  if (index.total === 0) return EMPTY_ITEMS;
  return index.fileLevel.get(normalizeOverlayPath(filePath)) ?? EMPTY_ITEMS;
}

/** Whether a `findingBus` or `reviewBus` event should trigger an overlay reload/refresh (OT-14.29).
 *  Returns `'findings'` when the event targets the current review run (fast path),
 *  `'reload'` when a different or newly created review ID may have superseded the current run
 *  (e.g. after Re-run review creates run B), or `'ignore'` when the event is empty. */
export function classifyOverlayEventAction(
  currentReviewId: string | null,
  eventReviewId: string | null | undefined,
  tick: number,
  kind: 'review' | 'finding',
): 'reload' | 'findings' | 'ignore' {
  if (tick <= 0 || !eventReviewId) return 'ignore';
  if (kind === 'review') return 'reload';
  if (!currentReviewId || currentReviewId !== eventReviewId) return 'reload';
  return 'findings';
}

/** Whether a `findingBus` triage update targets the currently loaded review run (OT-14.29). */
export function shouldRefreshOverlayForFindingEvent(
  currentReviewId: string | null,
  eventReviewId: string | null | undefined,
  tick: number,
): boolean {
  if (tick <= 0 || !eventReviewId) return false;
  return !currentReviewId || currentReviewId === eventReviewId;
}

export interface AiReviewTabStatus {
  running: boolean;
  /** Deduplicated unresolved count (active draft comments + open/accepted findings). */
  openCount: number;
  hasBlocker: boolean;
  tone: 'running' | 'danger' | 'warning' | 'neutral';
  /** Accessible status suffix for the PR "AI review" tab button. */
  ariaSuffix: string;
}

/** Derive the persistent "AI review" tab's live status dot and unresolved count (OT-14.29). */
export function aiReviewTabIndicator(
  reviewStatus: ReviewStatus | null | undefined,
  comments: readonly ReviewComment[],
  findings: readonly Finding[],
  triage?: readonly CommentTriage[],
): AiReviewTabStatus {
  const running = reviewStatus === 'running';
  const indexed = buildAiOverlayIndex(comments, findings, triage);
  const { resolvedCommentIds, representedFindingIds } = resolveCommentFindingLinks(comments, findings, triage);
  let unpathedCount = 0;
  let hasBlocker = false;

  for (const c of comments) {
    if (c.state !== 'draft' && !(c.state === 'approved' && !c.posted)) continue;
    if (resolvedCommentIds.has(c.id)) continue;
    if (c.severity === 'bug') hasBlocker = true;
    if (!normalizeOverlayPath(c.path)) unpathedCount += 1;
  }
  for (const f of findings) {
    if (!ACTIVE_FINDING_STATUSES.has(f.status)) continue;
    if (representedFindingIds.has(f.id)) {
      if (f.severity === 'critical' || f.severity === 'high') hasBlocker = true;
      continue;
    }
    if (f.severity === 'critical' || f.severity === 'high') hasBlocker = true;
    if (!normalizeOverlayPath(f.path)) unpathedCount += 1;
  }

  const openCount = indexed.total + unpathedCount;
  const tone: AiReviewTabStatus['tone'] = running
    ? 'running'
    : hasBlocker
      ? 'danger'
      : openCount > 0
        ? 'warning'
        : 'neutral';

  const parts: string[] = [];
  if (running) parts.push('running');
  if (openCount > 0) parts.push(`${openCount} ${openCount === 1 ? 'open finding' : 'open findings'}`);
  return { running, openCount, hasBlocker, tone, ariaSuffix: parts.join(', ') };
}
