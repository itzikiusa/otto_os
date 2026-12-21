// TypeScript interfaces for Thread Flows Pass 5 analytics, governance,
// provenance, performance diagnostics, and sanitized reporting (OT-06.04 .. OT-06.32).

import type { ThreadFlowTask } from '../../../lib/api/types';

export type {
  CriticalPathNode,
  CriticalPathReport,
  DiskProvisionEstimate,
  CapacityConstraint,
  CapacityUtilizationReport,
  FindingEvidenceTier,
  ClassifiedFinding,
  FindingEvidencePartition,
  ChecklistProvenanceEntry,
  ScopedReplanResult,
  InvalidatedTaskPreview,
  DirectionChangePreview,
  CauseCluster,
  VerdictContestation,
  PassMarginalYield,
  StartupVarianceReport,
  ExcludedReplaySample,
  ReplayExclusionImpact,
  ResourceUsagePoint,
  SpeedupResourceComparison,
  MinimalReproBundle,
  ChangedBranchLocation,
  ChangedBranchCoverage,
  CheckBranchCoverageReport,
  LineAttribution,
  CriterionDeferral,
  StepTimeBreakdown,
  TimeBreakdownReport,
  CriterionRetryCost,
  TaskSplitSuggestion,
  PlanRevision,
  ReplayCommandVersion,
  RetryStaggerSlot,
  RetryStaggerSchedule,
  SanitizedCompactReport,
  FlowInsightsReport,
} from '../../../lib/api/types/flow-insights';

export type { FlowPrSubsetFields, MissingTaskDependency } from '../../../lib/api/types/thread-flows';

export type TaskWithDeps = ThreadFlowTask;

export interface FileBlockEvent {
  file: string;
  task_id: string;
  task_title: string;
  reason: string;
  at: string;
}
