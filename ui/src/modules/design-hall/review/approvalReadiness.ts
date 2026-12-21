import type { DesignComment } from '../../../lib/api/types';

// ---------------------------------------------------------------------------
// OT-34.07 — Identify unresolved feedback carried into an approval request
// ---------------------------------------------------------------------------

export interface CarriedFeedbackThread {
  commentId: string;
  authorName: string;
  bodyPreview: string;
  originVersionId: string | null;
  originVersionSeq: number | null;
  replyCount: number;
  carriedFromPriorVersion: boolean;
  hasPin: boolean;
}

export interface ApprovalReadinessReport {
  artifactId: string;
  targetVersionId: string | null;
  targetVersionSeq: number | null;
  openThreadCount: number;
  carriedOverCount: number;
  resolvedThreadCount: number;
  canApproveCleanly: boolean;
  unresolvedThreads: CarriedFeedbackThread[];
  summary: string;
}

export function evaluateApprovalReadiness(
  artifactId: string,
  targetVersionId: string | null,
  targetVersionSeq: number | null,
  comments: readonly DesignComment[],
): ApprovalReadinessReport {
  const replyCounts = new Map<string, number>();
  for (const c of comments) {
    if (c.parent_id) {
      replyCounts.set(c.parent_id, (replyCounts.get(c.parent_id) ?? 0) + 1);
    }
  }

  const unresolved: CarriedFeedbackThread[] = [];
  let resolvedCount = 0;
  let carriedOverCount = 0;

  for (const c of comments) {
    if (c.parent_id) continue;
    if (c.resolved) {
      resolvedCount += 1;
      continue;
    }
    const carried =
      c.version_seq != null && targetVersionSeq != null
        ? c.version_seq < targetVersionSeq
        : c.version_id != null && targetVersionId != null && c.version_id !== targetVersionId;
    if (carried) carriedOverCount += 1;
    unresolved.push({
      commentId: c.id,
      authorName: c.author_name,
      bodyPreview: c.body.slice(0, 140),
      originVersionId: c.version_id,
      originVersionSeq: c.version_seq,
      replyCount: replyCounts.get(c.id) ?? 0,
      carriedFromPriorVersion: carried,
      hasPin: Boolean(c.pin || c.pin_3d),
    });
  }

  const openThreadCount = unresolved.length;
  const canApproveCleanly = openThreadCount === 0;
  const summary = canApproveCleanly
    ? 'All review feedback is resolved — ready to approve.'
    : carriedOverCount > 0
      ? `${openThreadCount} unresolved feedback ${openThreadCount === 1 ? 'thread' : 'threads'}, including ${carriedOverCount} carried over from an earlier version.`
      : `${openThreadCount} unresolved feedback ${openThreadCount === 1 ? 'thread' : 'threads'} on this version.`;

  return {
    artifactId,
    targetVersionId,
    targetVersionSeq,
    openThreadCount,
    carriedOverCount,
    resolvedThreadCount: resolvedCount,
    canApproveCleanly,
    unresolvedThreads: unresolved,
    summary,
  };
}

/** Format the approval confirmation copy including unresolved & carried-over feedback. */
export function buildApprovalConfirmText(
  artifactId: string,
  title: string,
  versionId: string,
  versionSeq: number,
  followers: number,
  comments: readonly DesignComment[],
): { body: string; readiness: ApprovalReadinessReport } {
  const readiness = evaluateApprovalReadiness(artifactId, versionId, versionSeq, comments);
  const parts = [`Approve v${versionSeq} of “${title}”?`];
  if (followers > 0) {
    parts.push(
      `${followers} ${followers === 1 ? 'design' : 'designs'} that follow its approved version will update to v${versionSeq}.`,
    );
  }
  if (!readiness.canApproveCleanly) {
    parts.push(`Warning: ${readiness.summary}`);
  }
  return { body: parts.join(' '), readiness };
}

export interface ServerApprovalReadiness {
  open_thread_count: number;
  carried_over_count: number;
  resolved_thread_count: number;
  can_approve_cleanly: boolean;
  summary: string;
}

/** Resolve approval confirmation text before opening the confirm modal:
 *  1. Consults the backend `/review/approval-readiness` endpoint for the target version
 *     so delayed or unloaded local comment stores never hide open/carried-over threads.
 *  2. Falls back to the local comments store ONLY if it has already loaded cleanly.
 *  3. If both the server readiness check and local comments are unavailable/failed,
 *     surfaces an explicit unavailable-check warning instead of approving silently. */
export async function resolveApprovalConfirmWithReadiness(opts: {
  artifactId: string;
  title: string;
  versionId: string;
  versionSeq: number;
  followers: number;
  fetchReadiness: () => Promise<ServerApprovalReadiness>;
  localComments: readonly DesignComment[];
  localLoaded: boolean;
  localError: string | null;
}): Promise<{ body: string; checkUnavailable: boolean; canApproveCleanly: boolean }> {
  const baseParts = [`Approve v${opts.versionSeq} of “${opts.title}”?`];
  if (opts.followers > 0) {
    baseParts.push(
      `${opts.followers} ${opts.followers === 1 ? 'design' : 'designs'} that follow its approved version will update to v${opts.versionSeq}.`,
    );
  }
  try {
    const server = await opts.fetchReadiness();
    if (!server.can_approve_cleanly) {
      baseParts.push(`Warning: ${server.summary}`);
    }
    return {
      body: baseParts.join(' '),
      checkUnavailable: false,
      canApproveCleanly: server.can_approve_cleanly,
    };
  } catch {
    if (opts.localLoaded && !opts.localError) {
      const local = buildApprovalConfirmText(
        opts.artifactId,
        opts.title,
        opts.versionId,
        opts.versionSeq,
        opts.followers,
        opts.localComments,
      );
      return {
        body: local.body,
        checkUnavailable: false,
        canApproveCleanly: local.readiness.canApproveCleanly,
      };
    }
    baseParts.push(
      'Warning: Couldn’t verify open review feedback for this version (readiness check unavailable). Cancel to retry or review open threads before approving.',
    );
    return {
      body: baseParts.join(' '),
      checkUnavailable: true,
      canApproveCleanly: false,
    };
  }
}
