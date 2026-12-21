// Pass 5 PR Discussions, Reviewer Verdicts, Handoff & Wait-Time Analytics.
// Pure TypeScript (unit-tested directly by `node --test`).
// Covers:
//   - OT-14.14: Navigate directly to discussions with unanswered questions
//   - OT-14.15: Show which replies arrived after the author's last push
//   - OT-14.17: Distinguish dismissed approvals from requested changes
//   - OT-14.23: Offer a handoff summary for a replacement reviewer
//   - OT-14.25: Track time waiting for review separately from author response time
import type { PrChecksResp, PrComment, PrCommit, PrDetail } from '../../lib/api/types';
import { parseMs, type PrWaitTimelineEvent } from './prWaitTime.ts';
import { plural } from '../../lib/plural.ts';
import { sameHead } from './pr-merge-gate.ts';
import { classifyPrChecks } from './prChecksState.ts';
import {
  createRevisionPin,
  evaluateRevisionPin,
  shortRevision,
  type RevisionGuardVerdict,
  type RevisionPin,
} from './prRevisionGuard.ts';

function normUser(u: string | null | undefined): string {
  return (u ?? '').trim().replace(/^@/, '').toLowerCase();
}

// ── OT-14.14: Navigate directly to discussions with unanswered questions ────

export interface UnansweredQuestionItem {
  threadId: string;
  commentId: string;
  askedBy: string;
  askedAt: string;
  excerpt: string;
  scope: 'inline' | 'general';
  path: string | null;
  line: number | null;
  side: 'old' | 'new' | null;
  /** True when a newer PR head arrived after this question was asked. */
  headMovedSinceQuestion: boolean;
  revisionPin: RevisionPin;
}

export interface UnansweredQuestionsReport {
  revisionPin: RevisionPin;
  items: UnansweredQuestionItem[];
  totalUnanswered: number;
}

const INTERROGATIVE_PROMPT_RE =
  /\b(?:could you|can you|would you|why (?:did|do|is|are)|how (?:does|do|should)|should (?:we|this)|is there a reason|what happens if|did we mean)\b/i;

function stripCodeAndUrls(body: string): string {
  return body
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`[^`\n]*`/g, ' ')
    .replace(/https?:\/\/\S+/gi, ' ')
    .trim();
}

export function looksLikeQuestion(body: string): boolean {
  const clean = stripCodeAndUrls(body);
  if (!clean) return false;
  if (clean.includes('?')) return true;
  return INTERROGATIVE_PROMPT_RE.test(clean);
}

function makeExcerpt(body: string, maxLen = 110): string {
  const oneLine = body.replace(/\s+/g, ' ').trim();
  return oneLine.length <= maxLen ? oneLine : `${oneLine.slice(0, maxLen - 1)}…`;
}

/**
 * Identify unresolved discussions (both inline and general) containing an
 * unanswered question and build direct navigation targets pinned to `headSha`.
 */
export function findUnansweredQuestions(
  comments: readonly PrComment[],
  prAuthor: string,
  opts?: {
    headSha?: string | null;
    lastPushAt?: string | null;
  },
): UnansweredQuestionsReport {
  const pin = createRevisionPin(opts?.headSha);
  const authorKey = normUser(prAuthor);
  const lastPushMs = parseMs(opts?.lastPushAt);
  const items: UnansweredQuestionItem[] = [];

  for (const root of comments) {
    if (root.resolved) continue;
    const chain: PrComment[] = [root, ...(root.replies ?? [])];
    // Find the latest message in the thread that asks a question.
    let latestQuestionIdx = -1;
    for (let i = chain.length - 1; i >= 0; i--) {
      if (looksLikeQuestion(chain[i].body)) {
        latestQuestionIdx = i;
        break;
      }
    }
    if (latestQuestionIdx === -1) continue;

    const qMsg = chain[latestQuestionIdx];
    const askerKey = normUser(qMsg.author);
    const laterMessages = chain.slice(latestQuestionIdx + 1);

    // A question asked by a reviewer is answered when the PR author (or another
    // participant) replies after it. A question asked by the PR author is
    // answered when someone other than the PR author replies after it.
    const answered = laterMessages.some((reply) => {
      const replierKey = normUser(reply.author);
      if (askerKey === authorKey) return replierKey !== authorKey;
      return replierKey === authorKey || replierKey !== askerKey;
    });
    if (answered) continue;

    const askedMs = parseMs(qMsg.created_at);
    const headMovedSinceQuestion =
      lastPushMs !== null && askedMs !== null && lastPushMs > askedMs;

    items.push({
      threadId: root.thread_id ?? root.id,
      commentId: qMsg.id,
      askedBy: qMsg.author,
      askedAt: qMsg.created_at,
      excerpt: makeExcerpt(qMsg.body),
      scope: root.path ? 'inline' : 'general',
      path: root.path,
      line: root.line,
      side: root.side ?? null,
      headMovedSinceQuestion,
      revisionPin: pin,
    });
  }

  // Inline unresolved questions first (file/line order), then general by oldest unanswered first.
  items.sort((a, b) => {
    if (a.scope !== b.scope) return a.scope === 'inline' ? -1 : 1;
    if (a.path && b.path && a.path !== b.path) return a.path.localeCompare(b.path);
    return (parseMs(a.askedAt) ?? 0) - (parseMs(b.askedAt) ?? 0);
  });

  return {
    revisionPin: pin,
    items,
    totalUnanswered: items.length,
  };
}

export function verifyQuestionActionRevision(
  item: UnansweredQuestionItem,
  liveHeadSha: string | null | undefined,
): RevisionGuardVerdict {
  return evaluateRevisionPin(item.revisionPin, liveHeadSha, undefined, 'thread response');
}

// ── OT-14.15: Show which replies arrived after the author's last push ───────

export interface PostPushReplyEntry {
  rootId: string;
  commentId: string;
  author: string;
  createdAt: string;
  path: string | null;
  line: number | null;
  excerpt: string;
  isReply: boolean;
}

export interface PostPushRepliesReport {
  revisionPin: RevisionPin;
  /** True only when an actual push boundary timestamp (not a commit author date) is available (OT-14.15). */
  pushBoundaryAvailable: boolean;
  pushBoundarySource: 'explicit_push' | 'unavailable';
  pushBoundaryNote: string | null;
  lastAuthorPushAt: string | null;
  lastAuthorPushSha: string | null;
  postPushCommentIds: ReadonlySet<string>;
  entries: PostPushReplyEntry[];
  countByThreadId: ReadonlyMap<string, number>;
}

export interface UnansweredQuestionNavTarget {
  threadId: string;
  path: string | null;
  line: number | null;
  side: 'old' | 'new' | null;
}

export type UnansweredQuestionNavDecision =
  | {
      kind: 'jump_file';
      clearCommitFilter: boolean;
      threadId: string;
      path: string;
      line: number | null;
      side: 'old' | 'new' | null;
    }
  | {
      kind: 'jump_conversation_thread';
      clearCommitFilter: boolean;
      threadId: string;
      rootCommentId: string;
      expandInline: boolean;
      includeResolved: boolean;
    };

/**
 * Unified navigation router for unanswered-question jumps shared by BOTH
 * `PrInsightsPanel` and `PrConversation` (OT-14.14).
 *
 * When the question's path was removed on H2 (absent from `diffPaths`) or its
 * inline anchor is outdated, routes to the Conversation thread ID (expanding
 * inline threads if needed) and clears any single-commit filter.
 */
export function resolveUnansweredQuestionNavigation(
  target: UnansweredQuestionNavTarget,
  ctx: {
    inlineComments: readonly Pick<PrComment, 'id' | 'thread_id' | 'path' | 'resolved' | 'outdated'>[];
    diffPaths: ReadonlySet<string> | null;
    activeCommitSha?: string | null;
  },
): UnansweredQuestionNavDecision {
  const clearCommitFilter = Boolean(ctx.activeCommitSha && ctx.activeCommitSha.trim());
  const inlineMatch = ctx.inlineComments.find((c) => (c.thread_id ?? c.id) === target.threadId);
  const pathRemovedOnCurrentHead =
    Boolean(target.path) &&
    ((ctx.diffPaths !== null && !ctx.diffPaths.has(target.path!)) || Boolean(inlineMatch?.outdated));

  if (target.path && !pathRemovedOnCurrentHead) {
    return {
      kind: 'jump_file',
      clearCommitFilter,
      threadId: target.threadId,
      path: target.path,
      line: target.line,
      side: target.side,
    };
  }

  return {
    kind: 'jump_conversation_thread',
    clearCommitFilter,
    threadId: target.threadId,
    rootCommentId: inlineMatch?.id ?? target.threadId,
    expandInline: Boolean(inlineMatch),
    includeResolved: Boolean(inlineMatch?.resolved),
  };
}

/**
 * Determine the author's last push boundary and tag every comment or reply
 * that arrived strictly after that push.
 *
 * Uses ONLY a recorded push timestamp (`explicitLastPushAt` or a
 * `source: 'recorded_push'` event) — NEVER conflates commit author dates
 * (`PrCommit.date`) or delayed poll observation timestamps (`source: 'poll_observed'`)
 * with push time (OT-14.15). When no recorded push boundary is available, marks
 * `pushBoundaryAvailable: false`.
 */
export function findPostPushReplies(
  comments: readonly PrComment[],
  _commits: readonly PrCommit[] | null | undefined,
  opts?: {
    headSha?: string | null;
    explicitLastPushAt?: string | null;
    observedPushEvents?: readonly ObservedPushEvent[];
    prAuthor?: string | null;
    /** Exclude comments written by the PR author themselves when highlighting reviewer replies. */
    excludeAuthorSelf?: boolean;
  },
): PostPushRepliesReport {
  const verifiedFromEvents = opts?.observedPushEvents
    ? resolveRecordedPushTimestamp(opts.observedPushEvents)
    : null;
  const candidatePushAt = opts?.explicitLastPushAt ?? verifiedFromEvents;
  const lastPushMs: number | null = parseMs(candidatePushAt);
  const lastPushAt: string | null = lastPushMs !== null ? (candidatePushAt ?? null) : null;
  const lastPushSha: string | null = opts?.headSha ?? null;
  const pushBoundaryAvailable = lastPushMs !== null;
  const sawPollOnly =
    !pushBoundaryAvailable && Boolean(opts?.observedPushEvents && hasUnverifiedPollPush(opts.observedPushEvents));

  const pin = createRevisionPin(opts?.headSha ?? lastPushSha);
  const authorKey = normUser(opts?.prAuthor);
  const postPushIds = new Set<string>();
  const entries: PostPushReplyEntry[] = [];
  const countByThread = new Map<string, number>();

  if (lastPushMs !== null) {
    for (const root of comments) {
      const chain: { msg: PrComment; isReply: boolean }[] = [
        { msg: root, isReply: false },
        ...(root.replies ?? []).map((r) => ({ msg: r, isReply: true })),
      ];
      for (const { msg, isReply } of chain) {
        if (opts?.excludeAuthorSelf && authorKey && normUser(msg.author) === authorKey) continue;
        const msgMs = parseMs(msg.created_at);
        if (msgMs !== null && msgMs > lastPushMs) {
          postPushIds.add(msg.id);
          countByThread.set(root.id, (countByThread.get(root.id) ?? 0) + 1);
          entries.push({
            rootId: root.id,
            commentId: msg.id,
            author: msg.author,
            createdAt: msg.created_at,
            path: root.path,
            line: root.line,
            excerpt: makeExcerpt(msg.body, 90),
            isReply,
          });
        }
      }
    }
  }

  entries.sort((a, b) => (parseMs(b.createdAt) ?? 0) - (parseMs(a.createdAt) ?? 0));

  return {
    revisionPin: pin,
    pushBoundaryAvailable,
    pushBoundarySource: pushBoundaryAvailable ? 'explicit_push' : 'unavailable',
    pushBoundaryNote: pushBoundaryAvailable
      ? null
      : sawPollOnly
        ? 'Head moved during polling, but the forge did not report an exact push timestamp — post-push reply filtering is unavailable.'
        : 'Exact push timestamp is unavailable from the forge (commit author dates and poll times are not push times).',
    lastAuthorPushAt: lastPushAt,
    lastAuthorPushSha: lastPushSha,
    postPushCommentIds: postPushIds,
    entries,
    countByThreadId: countByThread,
  };
}

// ── OT-14.17: Distinguish dismissed approvals from requested changes ────────

export type ReviewerVerdictKind =
  | 'approved'
  | 'dismissed_approval'
  | 'changes_requested'
  | 'commented'
  | 'pending';

export interface HistoricalReviewEvent {
  reviewer: string;
  state: 'approved' | 'changes_requested' | 'dismissed' | 'commented';
  submittedAt?: string | null;
  commitSha?: string | null;
  dismissedReason?: string | null;
}

export interface ClassifiedReviewerVerdict {
  name: string;
  avatarUrl: string | null;
  verdict: ReviewerVerdictKind;
  reviewedAt: string | null;
  reviewedCommitSha: string | null;
  /** True only for active `changes_requested` (NOT for `dismissed_approval`). */
  isBlockingChangeRequest: boolean;
  /** Set when a prior approval was dismissed (e.g. stale review dismissal on new push). */
  dismissalNote: string | null;
}

export interface ReviewerVerdictBreakdown {
  revisionPin: RevisionPin;
  reviewers: ClassifiedReviewerVerdict[];
  approved: ClassifiedReviewerVerdict[];
  dismissedApprovals: ClassifiedReviewerVerdict[];
  changesRequested: ClassifiedReviewerVerdict[];
  pending: ClassifiedReviewerVerdict[];
}

/**
 * Classify each reviewer into distinct verdict buckets so a dismissed approval
 * (for example, dismissed automatically when a second head arrived) is clearly
 * surfaced as `'dismissed_approval'` and never conflated with `'changes_requested'`.
 */
export function classifyReviewerVerdicts(
  pr: Pick<PrDetail, 'reviewers' | 'approved_by' | 'comments' | 'head_sha'>,
  history?: readonly HistoricalReviewEvent[],
): ReviewerVerdictBreakdown {
  const pin = createRevisionPin(pr.head_sha);

  // Collect review history per reviewer from explicit history + review summary comments.
  const eventsByUser = new Map<string, HistoricalReviewEvent[]>();
  const pushEv = (ev: HistoricalReviewEvent): void => {
    const k = normUser(ev.reviewer);
    if (!k) return;
    const list = eventsByUser.get(k) ?? [];
    list.push(ev);
    eventsByUser.set(k, list);
  };

  for (const ev of history ?? []) pushEv(ev);
  for (const c of pr.comments ?? []) {
    if (c.review_state) {
      pushEv({
        reviewer: c.author,
        state: c.review_state,
        submittedAt: c.created_at,
        dismissedReason: c.review_state === 'dismissed' ? makeExcerpt(c.body, 80) : null,
      });
    }
  }

  for (const list of eventsByUser.values()) {
    list.sort((a, b) => (parseMs(a.submittedAt) ?? 0) - (parseMs(b.submittedAt) ?? 0));
  }

  const byUser = new Map<string, ClassifiedReviewerVerdict>();

  const seedNames: {
    name: string;
    avatar_url: string | null;
    approved: boolean;
    changes_requested: boolean;
    reviewed_at: string | null;
  }[] =
    pr.reviewers.length > 0
      ? pr.reviewers.map((r) => ({
          name: r.name,
          avatar_url: r.avatar_url,
          approved: r.approved,
          changes_requested: r.changes_requested,
          reviewed_at: r.reviewed_at,
        }))
      : pr.approved_by.map((name) => ({
          name,
          avatar_url: null,
          approved: true,
          changes_requested: false,
          reviewed_at: null,
        }));

  // Ensure reviewers who appear only in dismissed history are also surfaced.
  for (const [k, evs] of eventsByUser) {
    if (!seedNames.some((s) => normUser(s.name) === k)) {
      const last = evs[evs.length - 1];
      seedNames.push({
        name: last.reviewer,
        avatar_url: null,
        approved: last.state === 'approved',
        changes_requested: last.state === 'changes_requested',
        reviewed_at: last.submittedAt ?? null,
      });
    }
  }

  for (const r of seedNames) {
    const key = normUser(r.name);
    const evs = eventsByUser.get(key) ?? [];
    const lastApproved = [...evs].reverse().find((e) => e.state === 'approved') ?? null;
    const lastDismissed = [...evs].reverse().find((e) => e.state === 'dismissed') ?? null;
    const lastOpinion =
      [...evs].reverse().find((e) => e.state === 'approved' || e.state === 'changes_requested' || e.state === 'dismissed') ??
      null;

    let verdict: ReviewerVerdictKind;
    let dismissalNote: string | null = null;
    let reviewedCommitSha: string | null = lastOpinion?.commitSha ?? null;

    if (r.changes_requested) {
      verdict = 'changes_requested';
    } else if (r.approved) {
      // Check if an explicit dismissal occurred after or superseded the approval on a newer head.
      const dismissedAfterPush =
        lastDismissed !== null &&
        lastOpinion?.state === 'dismissed';
      if (dismissedAfterPush) {
        verdict = 'dismissed_approval';
        reviewedCommitSha = lastApproved?.commitSha ?? lastDismissed.commitSha ?? null;
        dismissalNote = buildDismissalNote(lastApproved, lastDismissed, pr.head_sha);
      } else {
        verdict = 'approved';
      }
    } else if (lastDismissed !== null && lastOpinion?.state === 'dismissed') {
      verdict = 'dismissed_approval';
      reviewedCommitSha = lastApproved?.commitSha ?? lastDismissed.commitSha ?? null;
      dismissalNote = buildDismissalNote(lastApproved, lastDismissed, pr.head_sha);
    } else if (evs.some((e) => e.state === 'commented')) {
      verdict = 'commented';
    } else {
      verdict = 'pending';
    }

    byUser.set(key, {
      name: r.name,
      avatarUrl: r.avatar_url,
      verdict,
      reviewedAt: r.reviewed_at ?? lastOpinion?.submittedAt ?? null,
      reviewedCommitSha,
      isBlockingChangeRequest: verdict === 'changes_requested',
      dismissalNote,
    });
  }

  const reviewers = [...byUser.values()];
  return {
    revisionPin: pin,
    reviewers,
    approved: reviewers.filter((r) => r.verdict === 'approved'),
    dismissedApprovals: reviewers.filter((r) => r.verdict === 'dismissed_approval'),
    changesRequested: reviewers.filter((r) => r.verdict === 'changes_requested'),
    pending: reviewers.filter((r) => r.verdict === 'pending' || r.verdict === 'commented'),
  };
}

function buildDismissalNote(
  lastApproved: HistoricalReviewEvent | null,
  lastDismissed: HistoricalReviewEvent,
  liveHeadSha: string | null | undefined,
): string {
  const prevSha = lastApproved?.commitSha ?? lastDismissed.commitSha ?? null;
  if (prevSha && liveHeadSha && !sameHead(prevSha, liveHeadSha)) {
    return `Previously approved at ${shortRevision(prevSha)}; dismissed after push to ${shortRevision(liveHeadSha)}.`;
  }
  if (lastDismissed.dismissedReason) {
    return `Approval dismissed: ${lastDismissed.dismissedReason}`;
  }
  return 'Previously approved; approval was dismissed (not a change request).';
}

// ── OT-14.23: Offer a handoff summary for a replacement reviewer ────────────

export interface ReviewerHandoffSummary {
  revisionPin: RevisionPin;
  prNumber: number;
  prTitle: string;
  replacementReviewer: string | null;
  /** False when the PR diff has not been loaded yet (never falsely claims 0/0 files — OT-14.23). */
  fileCoverageKnown: boolean;
  viewedFiles: string[];
  remainingFiles: string[];
  unansweredQuestions: UnansweredQuestionItem[];
  dismissedApprovals: string[];
  changesRequestedBy: string[];
  failingChecks: string[];
  missingRequiredChecks: string[];
  localDraftNotesCount: number;
  markdown: string;
}

/**
 * Build a revision-pinned handoff summary for a replacement reviewer, keeping
 * unpublished local notes explicitly private (only mentioning count, never
 * leaking raw draft bodies).
 */
export function buildReviewerHandoffSummary(input: {
  pr: PrDetail;
  headSha: string;
  changedFiles: readonly string[];
  viewedFiles: ReadonlySet<string>;
  /** Explicit flag indicating whether the diff file list was loaded (defaults true when changedFiles is non-empty). */
  diffLoaded?: boolean;
  checks?: PrChecksResp | null;
  reviewHistory?: readonly HistoricalReviewEvent[];
  localDraftNotesCount?: number;
  replacementReviewer?: string | null;
  handoffNotes?: string | null;
}): ReviewerHandoffSummary {
  const pin = createRevisionPin(input.headSha);
  const fileCoverageKnown = input.diffLoaded ?? true;
  const viewed = fileCoverageKnown ? input.changedFiles.filter((p) => input.viewedFiles.has(p)) : [];
  const remaining = fileCoverageKnown ? input.changedFiles.filter((p) => !input.viewedFiles.has(p)) : [];
  const unanswered = findUnansweredQuestions(input.pr.comments, input.pr.author, { headSha: input.headSha });
  const verdicts = classifyReviewerVerdicts(input.pr, input.reviewHistory);
  const classifiedChecks = classifyPrChecks(input.pr, input.checks);
  const failingChecks = classifiedChecks.failing.map((c) => c.name);
  const missingRequiredChecks = classifiedChecks.missingRequired.map((m) => m.label);
  const localDrafts = Math.max(0, input.localDraftNotesCount ?? 0);

  const lines: string[] = [
    `### Review handoff for PR #${input.pr.number}: ${input.pr.title}`,
    `- **Pinned revision:** \`${shortRevision(input.headSha)}\` (\`${input.pr.source_branch}\` → \`${input.pr.target_branch}\`)`,
  ];
  if (input.replacementReviewer) {
    lines.push(`- **Handed off to:** ${input.replacementReviewer}`);
  }
  lines.push(
    fileCoverageKnown
      ? `- **Files reviewed:** ${viewed.length}/${input.changedFiles.length} (${plural(remaining.length, 'file')} remaining)`
      : `- **Files reviewed:** unknown (open the Files tab to load diff coverage)`,
  );

  if (verdicts.approved.length > 0) {
    lines.push(`- **Active approvals:** ${verdicts.approved.map((r) => r.name).join(', ')}`);
  }
  if (verdicts.dismissedApprovals.length > 0) {
    lines.push(
      `- **Dismissed approvals (re-approval needed):** ${verdicts.dismissedApprovals.map((r) => r.name).join(', ')}`,
    );
  }
  if (verdicts.changesRequested.length > 0) {
    lines.push(
      `- **Changes requested:** ${verdicts.changesRequested.map((r) => r.name).join(', ')}`,
    );
  }
  if (failingChecks.length > 0) {
    lines.push(`- **Failing CI checks:** ${failingChecks.join(', ')}`);
  }
  if (missingRequiredChecks.length > 0) {
    lines.push(`- **Missing required checks:** ${missingRequiredChecks.join(', ')}`);
  }
  if (unanswered.items.length > 0) {
    lines.push('', '#### Open questions waiting for answers');
    for (const q of unanswered.items.slice(0, 6)) {
      const loc = q.path ? ` (${q.path}${q.line != null ? `:${q.line}` : ''})` : '';
      lines.push(`- **${q.askedBy}**${loc}: ${q.excerpt}`);
    }
  }
  if (remaining.length > 0) {
    lines.push('', '#### Remaining unviewed files');
    for (const p of remaining.slice(0, 12)) lines.push(`- \`${p}\``);
    if (remaining.length > 12) lines.push(`- …and ${plural(remaining.length - 12, 'more file')}`);
  }
  if (input.handoffNotes?.trim()) {
    lines.push('', '#### Reviewer notes', input.handoffNotes.trim());
  }
  if (localDrafts > 0) {
    lines.push(
      '',
      `_Note: ${plural(localDrafts, 'unpublished local draft note')} remained local and was not included._`,
    );
  }

  return {
    revisionPin: pin,
    prNumber: input.pr.number,
    prTitle: input.pr.title,
    replacementReviewer: input.replacementReviewer ?? null,
    fileCoverageKnown,
    viewedFiles: viewed,
    remainingFiles: remaining,
    unansweredQuestions: unanswered.items,
    dismissedApprovals: verdicts.dismissedApprovals.map((r) => r.name),
    changesRequestedBy: verdicts.changesRequested.map((r) => r.name),
    failingChecks,
    missingRequiredChecks,
    localDraftNotesCount: localDrafts,
    markdown: lines.join('\n'),
  };
}

export function verifyHandoffRevision(
  summary: ReviewerHandoffSummary,
  liveHeadSha: string | null | undefined,
): RevisionGuardVerdict {
  return evaluateRevisionPin(summary.revisionPin, liveHeadSha, undefined, 'sharing reviewer handoff summary');
}

export {
  computePrWaitTimes, formatWaitDuration,
  type PrWaitEventKind, type PrWaitTimelineEvent, type PrWaitTimeBreakdown,
  type WaitCourt, type WaitTimeSegment,
} from './prWaitTime.ts';

export interface ObservedPushEvent {
  at: string;
  headSha?: string | null;
  actor?: string;
  /** Distinguish an actual forge-recorded push event (`recorded_push`, default)
   *  from a delayed poll observation (`poll_observed`), which MUST NOT be used
   *  as an exact push boundary for reply filtering or wait-time splits
   *  (OT-14.15 / OT-14.25). */
  source?: 'recorded_push' | 'poll_observed';
}

/** True only when `pe` carries an actual recorded push timestamp (never a delayed poll time). */
export function isRecordedPushEvent(pe: ObservedPushEvent): boolean {
  return pe.source !== 'poll_observed' && parseMs(pe.at) !== null;
}

/** Latest verified recorded push timestamp, or `null` when only poll observations exist (OT-14.15). */
export function resolveRecordedPushTimestamp(
  events: readonly ObservedPushEvent[] | null | undefined,
): string | null {
  let latestMs: number | null = null;
  let latestIso: string | null = null;
  for (const e of events ?? []) {
    if (!isRecordedPushEvent(e)) continue;
    const ms = parseMs(e.at);
    if (ms !== null && (latestMs === null || ms > latestMs)) {
      latestMs = ms;
      latestIso = e.at;
    }
  }
  return latestIso;
}

/** True when a head change was detected via polling without an exact forge push timestamp. */
export function hasUnverifiedPollPush(
  events: readonly ObservedPushEvent[] | null | undefined,
): boolean {
  return (events ?? []).some((e) => e.source === 'poll_observed');
}

/** Assess whether wait-time push timing is incomplete or missing (OT-14.25). */
export function assessWaitPushTiming(
  commits: readonly PrCommit[] | null | undefined,
  pushEvents: readonly ObservedPushEvent[] | null | undefined,
): { missingPushTiming: boolean; reason: string | null } {
  const hasRecorded = (pushEvents ?? []).some(isRecordedPushEvent);
  const hasPollOnly = hasUnverifiedPollPush(pushEvents);
  if (hasPollOnly && !hasRecorded) {
    return {
      missingPushTiming: true,
      reason:
        'A push was detected during polling without an exact forge push timestamp; wait split excludes the unverified poll time.',
    };
  }
  if (!hasRecorded && (commits === null || commits === undefined || commits.length > 1)) {
    return {
      missingPushTiming: true,
      reason:
        'Exact push timestamps aren’t reported by the forge; wait split reflects PR reviews and replies only.',
    };
  }
  return { missingPushTiming: false, reason: null };
}

/**
 * Derive wait-time timeline events directly from a loaded `PrDetail` and real
 * recorded push events (OT-14.25).
 *
 * NEVER fabricates `author_push` events from `PrCommit.date` (commit author
 * dates) OR from delayed `source: 'poll_observed'` timestamps, because a push
 * at 13:30 observed at 14:00 after a 12:00 changes-requested review would
 * otherwise falsely charge the author 2 hours instead of 90 minutes.
 */
export function buildWaitEventsFromPr(
  pr: PrDetail,
  commits: readonly PrCommit[] | null | undefined,
  opts?: { pushEvents?: readonly ObservedPushEvent[] },
): PrWaitTimelineEvent[] {
  const events: PrWaitTimelineEvent[] = [];
  const authorKey = normUser(pr.author);

  if (pr.created_at) {
    events.push({
      at: pr.created_at,
      kind: pr.draft ? 'opened_draft' : 'opened',
      actor: pr.author,
    });
  }

  const createdMs = parseMs(pr.created_at) ?? 0;
  for (const pe of opts?.pushEvents ?? []) {
    if (!isRecordedPushEvent(pe)) continue;
    const pMs = parseMs(pe.at);
    if (pMs !== null && pMs > createdMs) {
      events.push({
        at: pe.at,
        kind: 'author_push',
        actor: pe.actor ?? pr.author,
        headSha: pe.headSha ?? null,
      });
    }
  }
  // `commits` is retained for signature compatibility and availability checks
  // (whether commits loaded yet), never used as synthetic push timestamps.
  void commits;

  for (const r of pr.reviewers ?? []) {
    if (!r.reviewed_at) continue;
    if (r.changes_requested) {
      events.push({ at: r.reviewed_at, kind: 'changes_requested', actor: r.name });
    } else if (r.approved) {
      events.push({ at: r.reviewed_at, kind: 'approved', actor: r.name });
    }
  }

  for (const root of pr.comments ?? []) {
    const chain = [root, ...(root.replies ?? [])];
    for (const msg of chain) {
      const isAuthor = normUser(msg.author) === authorKey;
      if (msg.review_state === 'changes_requested') {
        events.push({ at: msg.created_at, kind: 'changes_requested', actor: msg.author });
      } else if (msg.review_state === 'approved') {
        events.push({ at: msg.created_at, kind: 'approved', actor: msg.author });
      } else if (!isAuthor && looksLikeQuestion(msg.body)) {
        events.push({ at: msg.created_at, kind: 'reviewer_question', actor: msg.author });
      } else if (isAuthor && msg !== root) {
        events.push({ at: msg.created_at, kind: 'author_reply', actor: msg.author });
      }
    }
  }

  if (pr.state === 'merged' || pr.state === 'declined') {
    events.push({
      at: pr.updated_at,
      kind: pr.state === 'merged' ? 'merged' : 'closed',
    });
  }

  return events;
}
