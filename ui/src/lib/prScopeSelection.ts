// Shared PR scope selection handoff & drift check (OT-13.26).
// Lives in ui/src/lib/ so both Threads (ThreadPrScopeModal / ThreadDetailsCard)
// and Git (CreatePr) share the exact reviewed scope without cross-module imports.

export type PrComparisonState = 'ready' | 'unavailable' | 'same_branch' | 'error';

export interface PrScopeSelection {
  repoId: string;
  sourceBranch: string;
  baseBranch: string;
  pinnedHead: string;
  comparisonState: PrComparisonState;
  verifiedAt: number;
}

export interface PrScopeDriftCheck {
  valid: boolean;
  requiresRecomparison: boolean;
  reason: string | null;
  baseChanged: boolean;
  headChanged: boolean;
  sourceChanged: boolean;
}

const pendingScopeByRepo = new Map<string, PrScopeSelection>();

export function setPendingPrScopeSelection(scope: PrScopeSelection): void {
  pendingScopeByRepo.set(scope.repoId, { ...scope });
}

export function peekPendingPrScopeSelection(repoId: string): PrScopeSelection | null {
  return pendingScopeByRepo.get(repoId) ?? null;
}

export function clearPendingPrScopeSelection(repoId: string): void {
  pendingScopeByRepo.delete(repoId);
}

/** Verify that the PR target base, source branch, and pinned HEAD still match
 *  the exact reviewed scope before submitting PR creation. If either base or
 *  pinned HEAD moved, require an updated comparison before sending. */
export function validatePrScopeTransition(
  reviewed: PrScopeSelection | null,
  live: { sourceBranch?: string | null; targetBase?: string | null; liveHeadSha?: string | null },
): PrScopeDriftCheck {
  if (!reviewed) {
    return {
      valid: true,
      requiresRecomparison: false,
      reason: null,
      baseChanged: false,
      headChanged: false,
      sourceChanged: false,
    };
  }
  const normalizeRef = (r: string | null | undefined): string =>
    (r ?? '').trim().replace(/^refs\/heads\//, '').replace(/^origin\//, '');
  const liveSource = normalizeRef(live.sourceBranch);
  const liveBase = normalizeRef(live.targetBase);
  const liveHead = (live.liveHeadSha ?? '').trim().toLowerCase();

  const sourceChanged = Boolean(liveSource && liveSource !== normalizeRef(reviewed.sourceBranch));
  const baseChanged = Boolean(liveBase && liveBase !== normalizeRef(reviewed.baseBranch));
  const headChanged = Boolean(
    liveHead && reviewed.pinnedHead && liveHead !== reviewed.pinnedHead.trim().toLowerCase(),
  );

  if (sourceChanged || baseChanged || headChanged) {
    const parts: string[] = [];
    if (baseChanged) parts.push(`base changed (${reviewed.baseBranch} → ${live.targetBase})`);
    if (headChanged) {
      parts.push(`HEAD moved (${reviewed.pinnedHead.slice(0, 8)} → ${liveHead.slice(0, 8)})`);
    }
    if (sourceChanged) parts.push(`source changed (${reviewed.sourceBranch} → ${live.sourceBranch})`);
    return {
      valid: false,
      requiresRecomparison: true,
      reason: `PR scope changed since preview: ${parts.join(', ')}. Review the updated comparison before creating the PR.`,
      baseChanged,
      headChanged,
      sourceChanged,
    };
  }

  return {
    valid: true,
    requiresRecomparison: false,
    reason: null,
    baseChanged: false,
    headChanged: false,
    sourceChanged: false,
  };
}
