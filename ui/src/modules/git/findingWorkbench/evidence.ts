import type { FindingDetail } from '../../../lib/api/types';
import type { AnchoredFindingRecord, FindingDecision } from '../reviewFindingsModel';
import type { ComponentRule, EscapedDefect, LensRunCost, ReleaseFindingRecord } from '../reviewAnalytics';
import {
  extractBeforeAfterFromEvents,
  extractVerificationAttemptsFromEvents,
  type BeforeAfterBehavior,
  type CandidateFixResult,
  type MinimalRegressionTest,
  type RegressionExample,
  type RejectedAlternative,
  type UnsafeFixAnnotation,
  type VerificationAttempt,
} from '../reviewFixEvidence';

export interface WorkbenchMeta {
  splitIds?: Record<string, string>;
  decisions?: Record<string, FindingDecision>;
  unsafeAnnotations?: UnsafeFixAnnotation[];
  regressionTests?: MinimalRegressionTest[];
  rejectedAlternatives?: RejectedAlternative[];
  riskDates?: Record<string, string>;
  fixExamples?: Record<string, RegressionExample>;
  fixCandidates?: Record<string, CandidateFixResult[]>;
  manualVerificationAttempts?: VerificationAttempt[];
  beforeAfterByFinding?: Record<string, BeforeAfterBehavior>;
  escapedDefects?: EscapedDefect[];
  lensCosts?: LensRunCost[];
  releaseHistory?: ReleaseFindingRecord[];
  componentRules?: ComponentRule[];
  upcomingPathsInput?: string;
  activeReleaseTag?: string;
}

// Tab counter and annotations must always refer to the same finding.
export function selectedEvidence(
  selectedId: string,
  findings: readonly AnchoredFindingRecord[],
  details: Readonly<Record<string, FindingDetail>>,
  meta: WorkbenchMeta,
) {
  const activeFinding = findings.find((f) => f.id === selectedId) ?? findings[0] ?? null;
  const events = activeFinding ? details[activeFinding.id]?.events ?? [] : [];
  const forActive = (item: { finding_id?: string }) => !!activeFinding && item.finding_id === activeFinding.id;
  const activeUnsafeAnnotations = (meta.unsafeAnnotations ?? []).filter(forActive);
  const activeRegressionTests = (meta.regressionTests ?? []).filter(forActive);
  const activeRejectedAlternatives = (meta.rejectedAlternatives ?? []).filter(forActive);
  const activeVerificationAttempts = activeFinding ? [
    ...extractVerificationAttemptsFromEvents(activeFinding, events),
    ...(meta.manualVerificationAttempts ?? []).filter(forActive),
  ] : [];
  const activeBeforeAfter = activeFinding
    ? extractBeforeAfterFromEvents(events) ?? meta.beforeAfterByFinding?.[activeFinding.id] ?? null
    : null;
  const count = activeUnsafeAnnotations.length + activeRegressionTests.length
    + activeRejectedAlternatives.length + activeVerificationAttempts.length;
  return {
    activeFinding, activeUnsafeAnnotations, activeRegressionTests, activeRejectedAlternatives,
    activeVerificationAttempts, activeBeforeAfter, count,
  };
}
