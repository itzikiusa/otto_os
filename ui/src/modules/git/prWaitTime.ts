import { createRevisionPin, type RevisionPin } from './prRevisionGuard.ts';

export function parseMs(iso: string | null | undefined): number | null {
  if (!iso) return null;
  const t = Date.parse(iso);
  return Number.isFinite(t) ? t : null;
}

// ── OT-14.25: Track time waiting for review separately from author response time ─

export type PrWaitEventKind =
  | 'opened'
  | 'opened_draft'
  | 'ready_for_review'
  | 'review_requested'
  | 'reviewer_question'
  | 'changes_requested'
  | 'approved'
  | 'author_reply'
  | 'author_push'
  | 'merged'
  | 'closed';

export interface PrWaitTimelineEvent {
  at: string;
  kind: PrWaitEventKind;
  actor?: string;
  headSha?: string | null;
}

export type WaitCourt = 'reviewer' | 'author' | 'ready_to_merge' | 'draft' | 'closed';

export interface WaitTimeSegment {
  court: WaitCourt;
  from: string;
  to: string;
  durationMs: number;
  trigger: PrWaitEventKind;
}

export interface PrWaitTimeBreakdown {
  revisionPin: RevisionPin;
  waitingForReviewMs: number;
  waitingForAuthorMs: number;
  readyToMergeMs: number;
  draftMs: number;
  totalActiveMs: number;
  currentCourt: WaitCourt;
  currentStreakMs: number;
  reviewTurns: number;
  authorTurns: number;
  segments: WaitTimeSegment[];
}

export function formatWaitDuration(ms: number): string {
  const safe = Math.max(0, Math.floor(ms));
  const mins = Math.floor(safe / 60_000);
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  if (hours < 24) return remMins > 0 ? `${hours}h ${remMins}m` : `${hours}h`;
  const days = Math.floor(hours / 24);
  const remHours = hours % 24;
  return remHours > 0 ? `${days}d ${remHours}h` : `${days}d`;
}

/**
 * Partition PR elapsed wall-clock time cleanly into time waiting on reviewers
 * vs time waiting on the PR author (plus ready-to-merge & draft time).
 * An author push (e.g. second head arriving) transitions the court from
 * `'author'` back to `'reviewer'` at the exact push timestamp.
 */
export function computePrWaitTimes(
  events: readonly PrWaitTimelineEvent[],
  nowIso: string,
  headSha?: string | null,
): PrWaitTimeBreakdown {
  const sorted = events
    .map((e) => ({ ev: e, ms: parseMs(e.at) }))
    .filter((x): x is { ev: PrWaitTimelineEvent; ms: number } => x.ms !== null)
    .sort((a, b) => a.ms - b.ms);

  const nowMs = parseMs(nowIso) ?? (sorted.length > 0 ? sorted[sorted.length - 1].ms : 0);
  const latestEventSha = [...sorted].reverse().find((x) => x.ev.headSha)?.ev.headSha ?? headSha;
  const pin = createRevisionPin(headSha ?? latestEventSha);

  let waitingForReviewMs = 0;
  let waitingForAuthorMs = 0;
  let readyToMergeMs = 0;
  let draftMs = 0;
  let reviewTurns = 0;
  let authorTurns = 0;
  const segments: WaitTimeSegment[] = [];

  if (sorted.length === 0) {
    return {
      revisionPin: pin,
      waitingForReviewMs: 0,
      waitingForAuthorMs: 0,
      readyToMergeMs: 0,
      draftMs: 0,
      totalActiveMs: 0,
      currentCourt: 'reviewer',
      currentStreakMs: 0,
      reviewTurns: 0,
      authorTurns: 0,
      segments: [],
    };
  }

  let court: WaitCourt = 'reviewer';
  let segStartMs = sorted[0].ms;
  let segStartIso = sorted[0].ev.at;
  let segTrigger: PrWaitEventKind = sorted[0].ev.kind;

  const nextCourtFor = (cur: WaitCourt, kind: PrWaitEventKind): WaitCourt => {
    switch (kind) {
      case 'opened_draft':
        return 'draft';
      case 'opened':
      case 'ready_for_review':
      case 'review_requested':
      case 'author_push':
      case 'author_reply':
        return cur === 'draft' && kind === 'author_push' ? 'draft' : 'reviewer';
      case 'changes_requested':
      case 'reviewer_question':
        return 'author';
      case 'approved':
        return 'ready_to_merge';
      case 'merged':
      case 'closed':
        return 'closed';
    }
  };

  const recordSegment = (endMs: number, endIso: string): void => {
    const dur = Math.max(0, endMs - segStartMs);
    if (dur <= 0 || court === 'closed') return;
    segments.push({ court, from: segStartIso, to: endIso, durationMs: dur, trigger: segTrigger });
    if (court === 'reviewer') waitingForReviewMs += dur;
    else if (court === 'author') waitingForAuthorMs += dur;
    else if (court === 'ready_to_merge') readyToMergeMs += dur;
    else if (court === 'draft') draftMs += dur;
  };

  court = nextCourtFor('reviewer', sorted[0].ev.kind);
  if (court === 'reviewer') reviewTurns += 1;
  else if (court === 'author') authorTurns += 1;

  for (let i = 1; i < sorted.length; i++) {
    const { ev, ms } = sorted[i];
    const next = nextCourtFor(court, ev.kind);
    if (next !== court) {
      recordSegment(ms, ev.at);
      court = next;
      segStartMs = ms;
      segStartIso = ev.at;
      segTrigger = ev.kind;
      if (court === 'reviewer') reviewTurns += 1;
      else if (court === 'author') authorTurns += 1;
    }
  }

  const endMs = Math.max(nowMs, segStartMs);
  recordSegment(endMs, nowIso);

  const currentStreakMs = court === 'closed' ? 0 : Math.max(0, endMs - segStartMs);
  return {
    revisionPin: pin,
    waitingForReviewMs,
    waitingForAuthorMs,
    readyToMergeMs,
    draftMs,
    totalActiveMs: waitingForReviewMs + waitingForAuthorMs + readyToMergeMs,
    currentCourt: court,
    currentStreakMs,
    reviewTurns,
    authorTurns,
    segments,
  };
}
