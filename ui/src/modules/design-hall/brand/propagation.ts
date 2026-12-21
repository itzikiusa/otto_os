// Pure helpers for reviewable brand propagation plans & per-artifact
// `approved_exception` presentation in the Brand Kit Impact modal (OT-34.02).

import type { BrandConsumer, BrandImpactResp, BrandTokenChange, Id } from '../../../lib/api/types';
import type { BadgeTone } from '../../../lib/status';

export interface ApprovedBrandException {
  artifact_id: Id;
  tokens: string[];
  override_values: Record<string, string>;
  reason: string;
  status: string;
  approved_by: Id;
  approved_at: string;
  kit_version_id?: Id | null;
}

export interface BrandPropagationItem {
  artifact_id: Id;
  title: string;
  studio: string;
  policy: string;
  action: string;
  propagated_tokens: string[];
  preserved_overrides: string[];
  approved_exception?: ApprovedBrandException | null;
  requires_approval: boolean;
  preview_summary: string;
}

export interface BrandPropagationPlan {
  kit_id: Id;
  base_version_id?: Id | null;
  changes: BrandTokenChange[];
  items: BrandPropagationItem[];
  to_propagate_count: number;
  preserved_exception_count: number;
  pinned_count: number;
  requires_approval_count: number;
}

export interface ExtendedBrandConsumer extends BrandConsumer {
  approved_exception?: ApprovedBrandException | null;
  overridden_tokens?: string[];
  propagated_tokens?: string[];
  propagation_action?: string;
  requires_approval?: boolean;
}

export interface ExtendedBrandImpactResp extends BrandImpactResp {
  consumers: ExtendedBrandConsumer[];
  propagation_plan?: BrandPropagationPlan;
}

export interface PropagatedArtifactResult {
  artifact_id: Id;
  version_id: Id;
  version_seq: number;
  status: string;
  requires_approval: boolean;
  propagated_tokens: string[];
  preserved_overrides: string[];
}

export interface BrandPropagateResp {
  applied: boolean;
  kit_id: Id;
  plan: BrandPropagationPlan;
  updated_artifacts: PropagatedArtifactResult[];
  preserved_exceptions: Id[];
  skipped_pinned: Id[];
}

export interface PropagationBadge {
  text: string;
  tone: BadgeTone;
}

/**
 * Derive a concise, reviewable propagation badge for a dependent artifact row.
 */
export function propagationBadge(c: ExtendedBrandConsumer, nextSeq: number): PropagationBadge {
  if (c.policy === 'pinned' || c.propagation_action === 'pinned_skip') {
    return { text: 'pinned · stays until updated', tone: 'warn' };
  }
  if (c.propagation_action === 'preserve_exception' || (c.approved_exception && (c.propagated_tokens?.length ?? 0) === 0)) {
    return { text: 'exception · override preserved', tone: 'ok' };
  }
  if (c.policy === 'follow_latest') {
    return { text: 'follows latest · review required on propagate', tone: 'info' };
  }
  return {
    text: `follows approved · approval required for v${nextSeq}`,
    tone: 'accent',
  };
}

/**
 * Summarize propagation counts for the modal header bar.
 */
export function summarizePropagationCounts(impact: ExtendedBrandImpactResp | null): {
  toPropagate: number;
  preservedExceptions: number;
  requiresApproval: number;
  pinned: number;
} {
  if (!impact) {
    return { toPropagate: 0, preservedExceptions: 0, requiresApproval: 0, pinned: 0 };
  }
  if (impact.propagation_plan) {
    return {
      toPropagate: impact.propagation_plan.to_propagate_count,
      preservedExceptions: impact.propagation_plan.preserved_exception_count,
      requiresApproval: impact.propagation_plan.requires_approval_count,
      pinned: impact.propagation_plan.pinned_count,
    };
  }
  const affected = impact.consumers.filter((c) => c.affected.length > 0);
  const pinned = affected.filter((c) => c.policy === 'pinned').length;
  const preservedExceptions = affected.filter((c) => c.propagation_action === 'preserve_exception').length;
  const toPropagate = Math.max(0, affected.length - pinned - preservedExceptions);
  return { toPropagate, preservedExceptions, requiresApproval: toPropagate, pinned };
}

/**
 * Determine the reviewed pre-save baseline version id to send with propagation
 * so saving a new head on a kit with no approved version never erases the diff.
 */
export function resolvePropagationBaselineVersionId(params: {
  reviewedImpact?: ExtendedBrandImpactResp | null;
  approvedVersionId?: Id | null;
  baseVersionId?: Id | null;
}): Id | undefined {
  return (
    params.reviewedImpact?.base_version_id ??
    params.reviewedImpact?.propagation_plan?.base_version_id ??
    params.approvedVersionId ??
    params.baseVersionId ??
    undefined
  );
}

/**
 * Orchestrate the BrandEditor "Save and propagate" flow: capture the pre-save
 * baseline before `save()` advances head, then apply propagation against that
 * exact baseline.
 */
export async function executeSaveAndPropagate<TDoc>(params: {
  proposedDoc: TDoc;
  commitMessage: string;
  reviewedImpact?: ExtendedBrandImpactResp | null;
  approvedVersionId?: Id | null;
  baseVersionId?: Id | null;
  save: () => Promise<boolean>;
  propagate: (req: {
    content: TDoc;
    base_version_id?: Id;
    apply: true;
    commit_message: string;
  }) => Promise<BrandPropagateResp>;
}): Promise<{ saved: boolean; result: BrandPropagateResp | null }> {
  const preSaveBaseVersionId = resolvePropagationBaselineVersionId({
    reviewedImpact: params.reviewedImpact,
    approvedVersionId: params.approvedVersionId,
    baseVersionId: params.baseVersionId,
  });
  const saved = await params.save();
  if (!saved) return { saved: false, result: null };
  const result = await params.propagate({
    content: params.proposedDoc,
    ...(preSaveBaseVersionId ? { base_version_id: preSaveBaseVersionId } : {}),
    apply: true,
    commit_message: params.commitMessage,
  });
  return { saved: true, result };
}
