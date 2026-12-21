// OT-03.05: Detect steering instructions that conflict with earlier queued
// instructions on the same thread, and plan thread-scoped resolutions without
// cross-thread leakage or duplicate sends when sibling focus changes.

export interface QueuedInstructionItem {
  id: string;
  threadId: string;
  text: string;
  createdAt?: string | null;
  error?: string | null;
}

export type DirectivePolarity = 'positive' | 'negative' | 'neutral';

export type ConflictSeverity = 'high' | 'medium';

export interface SteeringConflict {
  threadId: string;
  queuedId: string;
  /** 1-based position in the thread's queue. */
  queuedIndex: number;
  queuedText: string;
  severity: ConflictSeverity;
  conflictingTerms: string[];
  reason: string;
}

export interface SteeringConflictAnalysis {
  threadId: string;
  steeringText: string;
  conflicts: SteeringConflict[];
  hasConflict: boolean;
  summary: string | null;
}

export type SteeringResolutionMode = 'replace_queued' | 'keep_both' | 'cancel_steer';

export interface SteeringResolutionResult {
  threadId: string;
  submissionId: string;
  mode: SteeringResolutionMode;
  shouldSendSteer: boolean;
  removeQueuedIds: string[];
  reason: string;
}

const POSITIVE_MARKERS = /\b(?:add|enable|include|keep|run|execute|deploy|create|use|allow|write|commit|merge|install|apply|migrate|require|enforce)\b/gi;
const NEGATIVE_MARKERS = /\b(?:skip|avoid|disable|remove|drop|cancel|abort|stop|revert|block|forbid|never|ignore|omit|without|do\s+not|don['’]t|instead\s+of|hold\s+off)\b/gi;
const OVERRIDE_PHRASES = /\b(?:instead\s+of|cancel\s+the\s+earlier|ignore\s+the\s+previous|scratch\s+that|actually\s+don['’]t|stop\s+and|do\s+not\s+run)\b/i;

const STOP_WORDS = new Set([
  'the', 'and', 'for', 'with', 'that', 'this', 'from', 'into', 'onto', 'then',
  'when', 'what', 'which', 'where', 'there', 'here', 'just', 'only', 'also',
  'more', 'less', 'very', 'some', 'each', 'make', 'sure', 'please', 'now',
  'first', 'next', 'after', 'before', 'about', 'would', 'could', 'should',
  'have', 'has', 'had', 'will', 'shall', 'been', 'being', 'does', 'did',
  'add', 'enable', 'include', 'keep', 'run', 'execute', 'deploy', 'create',
  'use', 'allow', 'write', 'commit', 'merge', 'install', 'apply', 'migrate',
  'require', 'enforce', 'skip', 'avoid', 'disable', 'remove', 'drop', 'cancel',
  'abort', 'stop', 'revert', 'block', 'forbid', 'never', 'ignore', 'omit',
  'without', 'not', 'dont', 'instead', 'actually', 'earlier', 'previous', 'hold',
]);

function normalizeText(raw: string): string {
  return raw.replace(/\s+/g, ' ').trim();
}

export function classifyDirectivePolarity(text: string): DirectivePolarity {
  const clean = normalizeText(text);
  if (!clean) return 'neutral';
  const negHits = clean.match(NEGATIVE_MARKERS)?.length ?? 0;
  const posHits = clean.match(POSITIVE_MARKERS)?.length ?? 0;
  if (negHits > 0 && posHits === 0) return 'negative';
  if (posHits > 0 && negHits === 0) return 'positive';
  if (negHits > posHits) return 'negative';
  if (posHits > negHits && negHits === 0) return 'positive';
  // Mixed sentence like "skip migration and keep seed" leans negative for the skipped clause.
  if (negHits > 0) return 'negative';
  return 'neutral';
}

/** Extract normalized target tokens (file paths, flags, identifiers, domain nouns). */
export function extractTargetTerms(text: string): string[] {
  const clean = normalizeText(text).toLowerCase();
  if (!clean) return [];
  const rawTokens = clean.match(/[a-z0-9_./:-]{3,}/g) ?? [];
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of rawTokens) {
    const token = raw.replace(/^[:./-]+|[:.,;!?)'"’]+$/g, '');
    if (token.length < 3 || STOP_WORDS.has(token)) continue;
    // Also index basename of file paths so `src/db/migrate.ts` matches `migrate.ts`.
    if (!seen.has(token)) {
      seen.add(token);
      out.push(token);
    }
    if (token.includes('/')) {
      const base = token.slice(token.lastIndexOf('/') + 1);
      if (base.length >= 3 && !STOP_WORDS.has(base) && !seen.has(base)) {
        seen.add(base);
        out.push(base);
      }
    }
  }
  return out;
}

function opposingPolarities(a: DirectivePolarity, b: DirectivePolarity): boolean {
  return (a === 'positive' && b === 'negative') || (a === 'negative' && b === 'positive');
}

/** Detect conflicts between a steering instruction and earlier queued
 *  instructions belonging ONLY to `threadId`. Sibling threads are ignored. */
export function detectSteeringConflicts(
  threadId: string,
  steeringText: string,
  queuedItems: readonly QueuedInstructionItem[],
): SteeringConflictAnalysis {
  const cleanSteer = normalizeText(steeringText);
  if (!threadId || !cleanSteer) {
    return { threadId, steeringText: cleanSteer, conflicts: [], hasConflict: false, summary: null };
  }

  const steerPolarity = classifyDirectivePolarity(cleanSteer);
  const steerTerms = extractTargetTerms(cleanSteer);
  const steerTermSet = new Set(steerTerms);
  const explicitOverride = OVERRIDE_PHRASES.test(cleanSteer);

  const ownQueued = queuedItems.filter((item) => item.threadId === threadId && normalizeText(item.text).length > 0);
  const conflicts: SteeringConflict[] = [];

  for (let i = 0; i < ownQueued.length; i++) {
    const queued = ownQueued[i];
    const qText = normalizeText(queued.text);
    const qPolarity = classifyDirectivePolarity(qText);
    const qTerms = extractTargetTerms(qText);
    const overlap = qTerms.filter((t) => steerTermSet.has(t));

    const hasPolarityClash = overlap.length > 0 && opposingPolarities(steerPolarity, qPolarity);
    const hasExplicitOverrideOnTopic = explicitOverride && overlap.length > 0;
    const hasExplicitGlobalOverride = explicitOverride && overlap.length === 0 && ownQueued.length > 0 && /\b(?:earlier|previous)\b/i.test(cleanSteer);

    if (!hasPolarityClash && !hasExplicitOverrideOnTopic && !hasExplicitGlobalOverride) continue;

    const severity: ConflictSeverity = hasPolarityClash || hasExplicitOverrideOnTopic ? 'high' : 'medium';
    const topicLabel = overlap.slice(0, 3).join(', ');
    const reason = hasPolarityClash
      ? `Steering reverses queued #${i + 1} on ${topicLabel}`
      : hasExplicitOverrideOnTopic
        ? `Steering overrides queued #${i + 1} (${topicLabel})`
        : `Steering explicitly supersedes earlier queued instruction #${i + 1}`;

    conflicts.push({
      threadId,
      queuedId: queued.id,
      queuedIndex: i + 1,
      queuedText: qText,
      severity,
      conflictingTerms: overlap,
      reason,
    });
  }

  const summary =
    conflicts.length === 0
      ? null
      : conflicts.length === 1
        ? `Conflicts with queued #${conflicts[0].queuedIndex}: ${conflicts[0].reason}`
        : `Conflicts with ${conflicts.length} queued instructions (#${conflicts.map((c) => c.queuedIndex).join(', #')})`;

  return {
    threadId,
    steeringText: cleanSteer,
    conflicts,
    hasConflict: conflicts.length > 0,
    summary,
  };
}

/** Resolve a steering conflict strictly for the owning thread and deduplicate
 *  by `submissionId` so focus switches + late replies never trigger duplicate sends. */
export function resolveSteeringConflict(params: {
  analysis: SteeringConflictAnalysis;
  mode: SteeringResolutionMode;
  submissionId: string;
  sentSubmissionIds: ReadonlySet<string>;
  targetThreadId: string;
}): SteeringResolutionResult {
  const { analysis, mode, submissionId, sentSubmissionIds, targetThreadId } = params;
  if (targetThreadId !== analysis.threadId) {
    return {
      threadId: analysis.threadId,
      submissionId,
      mode: 'cancel_steer',
      shouldSendSteer: false,
      removeQueuedIds: [],
      reason: 'Thread mismatch — steering kept bound to its original thread',
    };
  }
  if (sentSubmissionIds.has(submissionId)) {
    return {
      threadId: analysis.threadId,
      submissionId,
      mode: 'cancel_steer',
      shouldSendSteer: false,
      removeQueuedIds: [],
      reason: 'Submission already sent — prevented duplicate steer',
    };
  }
  if (mode === 'cancel_steer') {
    return {
      threadId: analysis.threadId,
      submissionId,
      mode,
      shouldSendSteer: false,
      removeQueuedIds: [],
      reason: 'Steering canceled; queued instructions unchanged',
    };
  }
  if (mode === 'replace_queued') {
    return {
      threadId: analysis.threadId,
      submissionId,
      mode,
      shouldSendSteer: true,
      removeQueuedIds: analysis.conflicts.map((c) => c.queuedId),
      reason: `Removed ${analysis.conflicts.length} conflicting queued item(s) before steering`,
    };
  }
  return {
    threadId: analysis.threadId,
    submissionId,
    mode: 'keep_both',
    shouldSendSteer: true,
    removeQueuedIds: [],
    reason: 'Steering sent while keeping earlier queued instructions',
  };
}
