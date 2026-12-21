// OT-03.08: Quote a child answer back into the parent with a source link.
// OT-03.26: Refresh a linked thread excerpt and review the changes before sending.
// Both operations strictly bind parent/source thread IDs so late replies across
// sibling threads never misroute quotes or trigger duplicate sends.

export interface ChildAnswerQuoteInput {
  parentThreadId: string;
  childThreadId: string;
  childTitle: string;
  turnId: string;
  turnNumber: number | null;
  answerText: string;
  maxChars?: number;
  capturedAt?: string;
}

export interface QuotedChildAnswer {
  id: string;
  parentThreadId: string;
  childThreadId: string;
  childTitle: string;
  turnId: string;
  turnNumber: number | null;
  sourceLink: string;
  excerpt: string;
  omittedChars: number;
  fingerprint: string;
  capturedAt: string;
  markdown: string;
}

export interface ExcerptDiffLine {
  kind: 'unchanged' | 'added' | 'removed';
  text: string;
}

export interface LinkedExcerptDiff {
  changed: boolean;
  addedCount: number;
  removedCount: number;
  unchangedCount: number;
  lines: ExcerptDiffLine[];
  summary: string;
}

export interface LinkedExcerptDraft {
  id: string;
  targetThreadId: string;
  sourceThreadId: string;
  sourceTitle: string;
  sourceTurnId: string;
  sourceTurnNumber: number | null;
  sourceLink: string;
  originalExcerpt: string;
  originalFingerprint: string;
  refreshedExcerpt: string | null;
  refreshedTurnId: string | null;
  refreshedAt: string | null;
  diff: LinkedExcerptDiff | null;
  reviewState: 'current' | 'needs_review' | 'accepted' | 'kept_original';
  /** Always false until the author explicitly clicks Send — refresh never sends. */
  sent: boolean;
}

function stableHash(text: string): string {
  let h = 2166136261;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0).toString(16).padStart(8, '0');
}

function cleanExcerpt(raw: string, maxChars = 600): { excerpt: string; omittedChars: number } {
  const normalized = raw.replace(/\r\n?/g, '\n').trim();
  if (normalized.length <= maxChars) return { excerpt: normalized, omittedChars: 0 };
  const cut = normalized.slice(0, Math.max(1, maxChars - 1)).trimEnd();
  return { excerpt: `${cut}…`, omittedChars: normalized.length - cut.length };
}

export function buildThreadSourceLink(threadId: string, turnId?: string | null): string {
  const base = `otto://thread/${encodeURIComponent(threadId)}`;
  return turnId ? `${base}?turn=${encodeURIComponent(turnId)}` : base;
}

export interface ParsedThreadSourceLink {
  threadId: string;
  turnId: string | null;
}

/** Parse and validate an internal Otto thread/turn link (`otto://thread/<id>[?turn=<turnId>]`). */
export function parseThreadSourceLink(href: string | null | undefined): ParsedThreadSourceLink | null {
  if (!href) return null;
  const trimmed = href.trim();
  const match = /^otto:\/\/thread\/([A-Za-z0-9._~%-]+)(?:\?turn=([A-Za-z0-9._~%-]+))?$/i.exec(trimmed);
  if (!match) return null;
  try {
    const threadId = decodeURIComponent(match[1]).trim();
    const turnId = match[2] ? decodeURIComponent(match[2]).trim() : null;
    if (!threadId) return null;
    return { threadId, turnId: turnId || null };
  } catch {
    return null;
  }
}

/** Activate a validated internal thread/turn link from a rendered message (OT-03.08, OT-03.29).
 *  Always navigates strictly to the encoded source thread and focuses its turn even after
 *  sibling focus changes. */
export function activateThreadSourceLink(
  href: string | null | undefined,
  deps: {
    selectThread: (threadId: string) => void;
    focusTurn?: (threadId: string, turnId: string) => void;
  },
): boolean {
  const parsed = parseThreadSourceLink(href);
  if (!parsed) return false;
  deps.selectThread(parsed.threadId);
  if (parsed.turnId) deps.focusTurn?.(parsed.threadId, parsed.turnId);
  return true;
}

/** OT-03.08: Create a structured child-answer quote with source link bound to `parentThreadId`. */
export function createChildAnswerQuote(input: ChildAnswerQuoteInput): QuotedChildAnswer {
  const { excerpt, omittedChars } = cleanExcerpt(input.answerText, input.maxChars ?? 600);
  const label = input.childTitle.trim() || 'Child thread';
  const sourceLink = buildThreadSourceLink(input.childThreadId, input.turnId);
  const fingerprint = stableHash(excerpt);
  const turnLabel = input.turnNumber != null ? `turn #${input.turnNumber}` : `turn ${input.turnId}`;
  const quoted = excerpt
    .split('\n')
    .map((line) => (line ? `> ${line}` : '>'))
    .join('\n');
  const omittedNote = omittedChars > 0 ? `\n*(${omittedChars} characters omitted)*` : '';
  const markdown = `Quoted from [${label} (${turnLabel})](${sourceLink}):\n${quoted}${omittedNote}\n\n`;

  return {
    id: `quote:${input.parentThreadId}:${input.childThreadId}:${input.turnId}`,
    parentThreadId: input.parentThreadId,
    childThreadId: input.childThreadId,
    childTitle: label,
    turnId: input.turnId,
    turnNumber: input.turnNumber,
    sourceLink,
    excerpt,
    omittedChars,
    fingerprint,
    capturedAt: input.capturedAt ?? new Date().toISOString(),
    markdown,
  };
}

/** Safely append a child answer quote into the intended parent thread's draft text.
 *  Refuses cross-thread insertion and deduplicates identical quote IDs. */
export function attachChildQuoteToParentDraft(params: {
  draftThreadId: string;
  draftText: string;
  attachedQuoteIds: readonly string[];
  quote: QuotedChildAnswer;
}): { accepted: boolean; nextText: string; nextQuoteIds: string[]; reason?: string } {
  if (params.draftThreadId !== params.quote.parentThreadId) {
    return {
      accepted: false,
      nextText: params.draftText,
      nextQuoteIds: [...params.attachedQuoteIds],
      reason: 'Quote belongs to a different parent thread',
    };
  }
  if (params.attachedQuoteIds.includes(params.quote.id)) {
    return {
      accepted: false,
      nextText: params.draftText,
      nextQuoteIds: [...params.attachedQuoteIds],
      reason: 'Quote already attached to this draft',
    };
  }
  const prefix = params.draftText.trim() ? `${params.draftText.trimEnd()}\n\n` : '';
  return {
    accepted: true,
    nextText: `${prefix}${params.quote.markdown}`,
    nextQuoteIds: [...params.attachedQuoteIds, params.quote.id],
  };
}

/** Line-level LCS diff between original captured excerpt and refreshed excerpt. */
export function diffLinkedExcerpt(originalText: string, refreshedText: string): LinkedExcerptDiff {
  const a = originalText.replace(/\r\n?/g, '\n').split('\n');
  const b = refreshedText.replace(/\r\n?/g, '\n').split('\n');
  const n = a.length;
  const m = b.length;
  const dp: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0));
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const lines: ExcerptDiffLine[] = [];
  let i = 0;
  let j = 0;
  let addedCount = 0;
  let removedCount = 0;
  let unchangedCount = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      lines.push({ kind: 'unchanged', text: a[i] });
      unchangedCount++;
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      lines.push({ kind: 'removed', text: a[i] });
      removedCount++;
      i++;
    } else {
      lines.push({ kind: 'added', text: b[j] });
      addedCount++;
      j++;
    }
  }
  while (i < n) {
    lines.push({ kind: 'removed', text: a[i++] });
    removedCount++;
  }
  while (j < m) {
    lines.push({ kind: 'added', text: b[j++] });
    addedCount++;
  }
  const changed = addedCount > 0 || removedCount > 0;
  const summary = changed
    ? `+${addedCount} added, −${removedCount} removed`
    : 'Source excerpt unchanged';
  return { changed, addedCount, removedCount, unchangedCount, lines, summary };
}

/** OT-03.26: Create a draft linked excerpt bound to `targetThreadId`. */
export function createLinkedExcerptDraft(params: {
  targetThreadId: string;
  sourceThreadId: string;
  sourceTitle: string;
  sourceTurnId: string;
  sourceTurnNumber: number | null;
  excerpt: string;
}): LinkedExcerptDraft {
  const clean = params.excerpt.replace(/\r\n?/g, '\n').trim();
  return {
    id: `excerpt:${params.targetThreadId}:${params.sourceThreadId}:${params.sourceTurnId}`,
    targetThreadId: params.targetThreadId,
    sourceThreadId: params.sourceThreadId,
    sourceTitle: params.sourceTitle.trim() || 'Linked thread',
    sourceTurnId: params.sourceTurnId,
    sourceTurnNumber: params.sourceTurnNumber,
    sourceLink: buildThreadSourceLink(params.sourceThreadId, params.sourceTurnId),
    originalExcerpt: clean,
    originalFingerprint: stableHash(clean),
    refreshedExcerpt: null,
    refreshedTurnId: null,
    refreshedAt: null,
    diff: null,
    reviewState: 'current',
    sent: false,
  };
}

/** Refresh a linked thread excerpt against the latest source turn text and
 *  prepare a review diff without sending or overwriting the draft silently. */
export function refreshLinkedExcerpt(
  draft: LinkedExcerptDraft,
  latest: { sourceThreadId: string; turnId: string; text: string; refreshedAt?: string },
): LinkedExcerptDraft {
  if (latest.sourceThreadId !== draft.sourceThreadId) return draft;
  const cleanLatest = latest.text.replace(/\r\n?/g, '\n').trim();
  const diff = diffLinkedExcerpt(draft.originalExcerpt, cleanLatest);
  if (!diff.changed) {
    return {
      ...draft,
      refreshedExcerpt: cleanLatest,
      refreshedTurnId: latest.turnId,
      refreshedAt: latest.refreshedAt ?? new Date().toISOString(),
      diff,
      reviewState: 'current',
    };
  }
  return {
    ...draft,
    refreshedExcerpt: cleanLatest,
    refreshedTurnId: latest.turnId,
    refreshedAt: latest.refreshedAt ?? new Date().toISOString(),
    diff,
    reviewState: 'needs_review',
  };
}

/** Accept the refreshed excerpt after reviewing the diff. Never triggers send. */
export function acceptRefreshedExcerpt(draft: LinkedExcerptDraft): LinkedExcerptDraft {
  if (draft.refreshedExcerpt === null) return draft;
  const nextTurnId = draft.refreshedTurnId ?? draft.sourceTurnId;
  return {
    ...draft,
    sourceTurnId: nextTurnId,
    sourceLink: buildThreadSourceLink(draft.sourceThreadId, nextTurnId),
    originalExcerpt: draft.refreshedExcerpt,
    originalFingerprint: stableHash(draft.refreshedExcerpt),
    reviewState: 'accepted',
  };
}

/** Keep the originally captured excerpt after reviewing the diff. */
export function keepOriginalExcerpt(draft: LinkedExcerptDraft): LinkedExcerptDraft {
  return {
    ...draft,
    reviewState: 'kept_original',
  };
}

/** True only when the draft excerpt has no unresolved source diff blocking send. */
export function canSendLinkedExcerpt(draft: LinkedExcerptDraft): boolean {
  return !draft.sent && draft.reviewState !== 'needs_review';
}
