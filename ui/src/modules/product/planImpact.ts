// Requirement-revision diffing & implementation-plan impact review (OT-32.01).
// Mirrors `crates/otto-product/src/plan_impact.rs`.
import { api } from '../../lib/api/client';

export type TaskReviewStatus = 'unchanged' | 'impacted' | 'needs_replan';
export type RequirementChangeKind = 'added' | 'modified' | 'removed';

export interface RequirementChange {
  id: string;
  section: string;
  kind: RequirementChangeKind;
  before?: string;
  after?: string;
  changed_terms: string[];
}

export interface TaskImpact {
  task_index: number;
  title: string;
  line_index: number;
  progress_status: string;
  review_status: TaskReviewStatus;
  preserve_approval: boolean;
  matched_change_ids: string[];
  reasons: string[];
}

export interface TestImpact {
  id: string;
  title: string;
  category: string;
  current_status: string;
  review_status: TaskReviewStatus;
  preserve_approval: boolean;
  matched_change_ids: string[];
  reasons: string[];
}

export interface DesignImpact {
  id: string;
  name: string;
  kind: string;
  review_status: TaskReviewStatus;
  preserve_approval: boolean;
  matched_change_ids: string[];
  reasons: string[];
}

export interface PlanImpactSummary {
  requirement_changes: number;
  unchanged_tasks: number;
  impacted_tasks: number;
  needs_replan_tasks: number;
  preserved_task_approvals: number;
  affected_tests: number;
  preserved_test_approvals: number;
  affected_designs: number;
  preserved_design_approvals: number;
  unmapped_added_requirements: number;
}

export interface PlanImpactReport {
  has_changes: boolean;
  changes: RequirementChange[];
  tasks: TaskImpact[];
  tests: TestImpact[];
  designs: DesignImpact[];
  unmapped_added_requirements: string[];
  summary: PlanImpactSummary;
}

export interface PlanImpactReq {
  base_version_id?: string;
  target_version_id?: string;
  updated_body_md?: string;
}

/** Fetch requirement-revision impact against the story's existing plan, tests, and designs. */
export function fetchPlanImpact(storyId: string, req?: PlanImpactReq): Promise<PlanImpactReport> {
  const path = `/product/stories/${encodeURIComponent(storyId)}/plan/impact`;
  return req ? api.post<PlanImpactReport>(path, req) : api.get<PlanImpactReport>(path);
}

/** Human-readable review badge label for a task/test/design impact status. */
export function reviewStatusLabel(status: TaskReviewStatus): string {
  if (status === 'needs_replan') return 'Needs replan';
  if (status === 'impacted') return 'Impacted';
  return 'Unchanged · approval preserved';
}

/** Partition plan tasks into affected items needing review vs preserved unchanged items. */
export function partitionTaskImpacts(report: PlanImpactReport): {
  affected: TaskImpact[];
  preserved: TaskImpact[];
} {
  const affected: TaskImpact[] = [];
  const preserved: TaskImpact[] = [];
  for (const t of report.tasks) {
    if (t.review_status === 'unchanged' && t.preserve_approval) preserved.push(t);
    else affected.push(t);
  }
  return { affected, preserved };
}

/** Partition linked test cases into affected items vs preserved unchanged items (OT-32.01). */
export function partitionTestImpacts(report: PlanImpactReport): {
  affected: TestImpact[];
  preserved: TestImpact[];
} {
  const affected: TestImpact[] = [];
  const preserved: TestImpact[] = [];
  for (const t of report.tests ?? []) {
    if (t.review_status === 'unchanged' && t.preserve_approval) preserved.push(t);
    else affected.push(t);
  }
  return { affected, preserved };
}

/** Partition linked designs/mockups into affected items vs preserved unchanged items (OT-32.01). */
export function partitionDesignImpacts(report: PlanImpactReport): {
  affected: DesignImpact[];
  preserved: DesignImpact[];
} {
  const affected: DesignImpact[] = [];
  const preserved: DesignImpact[] = [];
  for (const d of report.designs ?? []) {
    if (d.review_status === 'unchanged' && d.preserve_approval) preserved.push(d);
    else affected.push(d);
  }
  return { affected, preserved };
}
