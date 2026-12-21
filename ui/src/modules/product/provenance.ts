// Provenance gate separating supported requirements (with verified source refs)
// from agent assumptions requiring explicit owner confirmation (OT-32.03).
// Mirrors `crates/otto-product/src/provenance.rs`.
import { api } from '../../lib/api/client';

export type ProvenanceKind = 'supported_requirement' | 'agent_assumption';
export type SourceRefKind =
  | 'story_section'
  | 'answered_question'
  | 'story_note'
  | 'attachment'
  | 'owner_decision'
  | 'analysis_finding';
export type ConfirmationState =
  | 'grounded'
  | 'pending_confirmation'
  | 'confirmed_by_owner'
  | 'rejected';

export interface SourceRef {
  kind: SourceRefKind;
  ref_id: string;
  label: string;
  excerpt?: string;
}

export interface OwnerDecision {
  criterion_id: string;
  criterion_text?: string;
  decided_by: string;
  decision_note: string;
  confirmed: boolean;
}

export interface ClassifiedCriterion {
  id: string;
  text: string;
  mandatory: boolean;
  classification: ProvenanceKind;
  confirmation: ConfirmationState;
  source_refs: SourceRef[];
  rationale?: string;
  owner_decision?: OwnerDecision;
}

export interface ProvenanceSummary {
  total: number;
  supported_count: number;
  assumption_count: number;
  confirmed_assumption_count: number;
  unconfirmed_mandatory_count: number;
}

export interface ProvenanceReport {
  items: ClassifiedCriterion[];
  ready_to_start: boolean;
  blocking_assumption_ids: string[];
  summary: ProvenanceSummary;
}

export interface ConfirmAssumptionReq {
  criterion_id: string;
  criterion_text?: string;
  decision_note: string;
  confirmed?: boolean;
}

/** Load the story's provenance classification report (`GET …/provenance`). */
export function fetchStoryProvenance(storyId: string): Promise<ProvenanceReport> {
  return api.get<ProvenanceReport>(`/product/stories/${encodeURIComponent(storyId)}/provenance`);
}

/** Record an explicit owner confirmation or rejection for an agent assumption. */
export function confirmStoryAssumption(
  storyId: string,
  req: ConfirmAssumptionReq,
): Promise<ProvenanceReport> {
  return api.post<ProvenanceReport>(
    `/product/stories/${encodeURIComponent(storyId)}/provenance/confirm`,
    req,
  );
}

/** Split classified criteria into supported requirements vs agent assumptions. */
export function splitProvenanceItems(report: ProvenanceReport): {
  supported: ClassifiedCriterion[];
  assumptions: ClassifiedCriterion[];
  blocking: ClassifiedCriterion[];
} {
  const supported: ClassifiedCriterion[] = [];
  const assumptions: ClassifiedCriterion[] = [];
  const blocking: ClassifiedCriterion[] = [];
  const blockSet = new Set(report.blocking_assumption_ids);
  for (const item of report.items) {
    if (item.classification === 'supported_requirement') supported.push(item);
    else assumptions.push(item);
    if (blockSet.has(item.id)) blocking.push(item);
  }
  return { supported, assumptions, blocking };
}
