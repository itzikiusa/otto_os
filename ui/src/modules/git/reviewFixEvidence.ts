// Fix comparison, unsafe-fix annotations, minimal regression test attachment,
// verification failure linking, before/after verification behavior, and
// rejected-alternative evidence bundles (OT-15.04, OT-15.07, OT-15.08,
// OT-15.09, OT-15.10, OT-15.23).

import type { FindingEvent } from '../../lib/api/types';
import {
  normalizeFindingPath,
  stableDigestHex,
  type AnchoredFindingRecord,
} from './reviewFindingsModel.ts';

// ---------------------------------------------------------------------------
// OT-15.04 — Compare competing fixes against the same regression example
// ---------------------------------------------------------------------------

export interface RegressionExample {
  example_id: string;
  finding_id: string;
  command: string;
  input_fixture: string;
  expected_behavior: string;
  digest: string;
}

export interface CandidateFixResult {
  fix_id: string;
  label: string;
  author: string;
  target_revision: string;
  example_id: string;
  passed: boolean;
  exit_code: number;
  observed_behavior: string;
  output_digest: string;
  duration_ms: number;
  lines_changed: number;
  regressions_introduced: number;
}

export interface FixComparisonReport {
  example: RegressionExample;
  ranked_candidates: CandidateFixResult[];
  recommended_fix_id: string | null;
  rejected_fix_ids: string[];
  summary: string;
}

export function createRegressionExample(input: {
  example_id: string;
  finding_id: string;
  command: string;
  input_fixture: string;
  expected_behavior: string;
}): RegressionExample {
  const digest = stableDigestHex(
    `reg-ex:v1|${input.command}|${input.input_fixture}|${input.expected_behavior}`,
  );
  return { ...input, digest };
}

export function createCandidateFixResult(input: Omit<CandidateFixResult, 'output_digest'>): CandidateFixResult {
  return {
    ...input,
    output_digest: stableDigestHex(input.observed_behavior),
  };
}

/** Compare >= 2 competing fixes evaluated against the exact same regression example (OT-15.04). */
export function compareCompetingFixes(
  example: RegressionExample,
  candidates: readonly CandidateFixResult[],
): FixComparisonReport {
  if (candidates.length < 2) {
    throw new Error('Comparing competing fixes requires at least two candidate fixes.');
  }
  for (const c of candidates) {
    if (c.example_id !== example.example_id) {
      throw new Error('All competing fixes must target the exact same regression example.');
    }
  }

  const isCleanPass = (c: CandidateFixResult): boolean =>
    c.passed && c.exit_code === 0 && c.regressions_introduced === 0;

  const ranked = [...candidates].sort((a, b) => {
    const cleanCmp = Number(isCleanPass(b)) - Number(isCleanPass(a));
    if (cleanCmp !== 0) return cleanCmp;
    const passCmp = Number(b.passed) - Number(a.passed);
    if (passCmp !== 0) return passCmp;
    if (a.regressions_introduced !== b.regressions_introduced) {
      return a.regressions_introduced - b.regressions_introduced;
    }
    if (a.lines_changed !== b.lines_changed) return a.lines_changed - b.lines_changed;
    if (a.duration_ms !== b.duration_ms) return a.duration_ms - b.duration_ms;
    return a.fix_id.localeCompare(b.fix_id);
  });

  const recommended = ranked[0] && isCleanPass(ranked[0]) ? ranked[0].fix_id : null;
  const rejected = ranked.filter((c) => !isCleanPass(c)).map((c) => c.fix_id);
  const passingCount = ranked.length - rejected.length;

  const summary = recommended
    ? `Fix ${recommended} passed regression example ${example.example_id} cleanly (${passingCount} of ${ranked.length} passed).`
    : `No candidate fix passed regression example ${example.example_id} without regressions (0 of ${ranked.length}).`;

  return {
    example: { ...example },
    ranked_candidates: ranked,
    recommended_fix_id: recommended,
    rejected_fix_ids: rejected,
    summary,
  };
}

// ---------------------------------------------------------------------------
// OT-15.07 — Let maintainers annotate why a suggested fix was unsafe
// ---------------------------------------------------------------------------

export type UnsafeFixHazard =
  | 'data_loss'
  | 'security_regression'
  | 'race_condition'
  | 'breaking_api'
  | 'partial_fix'
  | 'other';

export interface UnsafeFixAnnotation {
  annotation_id: string;
  finding_id: string;
  suggested_fix_id: string;
  hazard: UnsafeFixHazard;
  rationale: string;
  annotated_by: string;
  annotated_at: string;
  blocks_auto_apply: boolean;
}

export function annotateUnsafeFix(
  finding: AnchoredFindingRecord,
  input: {
    suggested_fix_id: string;
    hazard: UnsafeFixHazard;
    rationale: string;
    annotated_by: string;
    annotated_at: string;
  },
): UnsafeFixAnnotation {
  const suggestedFixId = input.suggested_fix_id.trim();
  const rationale = input.rationale.trim();
  const annotatedBy = input.annotated_by.trim();
  if (!suggestedFixId) throw new Error('suggested_fix_id is required.');
  if (!rationale) throw new Error('Unsafe-fix rationale is required.');
  if (!annotatedBy) throw new Error('Maintainer identity (annotated_by) is required.');

  const annotationId = `ufa-${stableDigestHex(`unsafe-fix:v1|${finding.id}|${suggestedFixId}|${annotatedBy}|${rationale}`).slice(0, 12)}`;
  return {
    annotation_id: annotationId,
    finding_id: finding.id,
    suggested_fix_id: suggestedFixId,
    hazard: input.hazard,
    rationale,
    annotated_by: annotatedBy,
    annotated_at: input.annotated_at,
    blocks_auto_apply: true,
  };
}

/** Build a finding-id -> reason map for every unsafe-fix annotation that blocks
 *  auto-apply, so both `FindingsBoard` (after reload with Workbench closed) and
 *  `FindingWorkbenchPanel` enforce and display the exact same saved rationales
 *  (OT-15.07). */
export function extractUnsafeFixBlocks(
  annotations: readonly UnsafeFixAnnotation[] | undefined,
): Record<string, string> {
  const blocks: Record<string, string> = {};
  for (const ann of annotations ?? []) {
    if (ann.blocks_auto_apply && ann.finding_id && ann.rationale.trim()) {
      blocks[ann.finding_id] = `${ann.hazard}: ${ann.rationale.trim()}`;
    }
  }
  return blocks;
}

// ---------------------------------------------------------------------------
// OT-15.08 — Attach a minimal regression test to a finding
// ---------------------------------------------------------------------------

export interface MinimalRegressionTest {
  test_id: string;
  finding_id: string;
  name: string;
  file_path: string;
  command: string;
  snippet: string;
  fails_on_revision: string;
  passes_on_revision: string | null;
  digest: string;
  attached_by: string;
  attached_at: string;
}

export function attachMinimalRegressionTest(
  finding: AnchoredFindingRecord,
  input: {
    name: string;
    file_path: string;
    command: string;
    snippet: string;
    passes_on_revision?: string | null;
    attached_by: string;
    attached_at: string;
  },
): { finding: AnchoredFindingRecord; test: MinimalRegressionTest } {
  const name = input.name.trim();
  const filePath = normalizeFindingPath(input.file_path);
  const command = input.command.trim();
  const snippet = input.snippet;
  if (!name) throw new Error('Regression test name is required.');
  if (!filePath || !command) throw new Error('Regression test requires file_path and command.');
  if (!snippet.trim()) throw new Error('Regression test snippet is required.');

  const digest = stableDigestHex(`reg-test:v1|${finding.id}|${filePath}|${command}|${snippet.trim()}`);
  const test: MinimalRegressionTest = {
    test_id: `rt-${digest.slice(0, 12)}`,
    finding_id: finding.id,
    name,
    file_path: filePath,
    command,
    snippet,
    fails_on_revision: finding.revision,
    passes_on_revision: input.passes_on_revision?.trim() || null,
    digest,
    attached_by: input.attached_by.trim() || 'maintainer',
    attached_at: input.attached_at,
  };

  return {
    finding: { ...finding, linked_test: `${filePath}::${name}` },
    test,
  };
}

// ---------------------------------------------------------------------------
// OT-15.09 — Link a verification failure to the exact attempted fix
// ---------------------------------------------------------------------------

export type VerificationAttemptVerdict = 'passed' | 'failed' | 'unverified';

export interface VerificationAttempt {
  attempt_id: string;
  finding_id: string;
  attempted_fix_id: string;
  attempted_commit_sha: string;
  test_command: string;
  exit_code: number;
  verdict: VerificationAttemptVerdict;
  failure_excerpt: string;
  output_digest: string;
  recorded_at: string;
}

export function linkVerificationFailure(
  finding: AnchoredFindingRecord,
  input: {
    attempted_fix_id: string;
    attempted_commit_sha: string;
    test_command: string;
    exit_code: number;
    failure_output: string;
    recorded_at: string;
  },
): VerificationAttempt {
  const fixId = input.attempted_fix_id.trim();
  const commitSha = input.attempted_commit_sha.trim();
  if (!fixId || !commitSha) {
    throw new Error('Verification failure requires attempted_fix_id and attempted_commit_sha.');
  }
  if (input.exit_code === 0) {
    throw new Error('Verification failure must have a non-zero exit code.');
  }

  const outputDigest = stableDigestHex(input.failure_output);
  const attemptId = `va-${stableDigestHex(`vfail:v1|${finding.id}|${fixId}|${commitSha}|${outputDigest}`).slice(0, 12)}`;
  return {
    attempt_id: attemptId,
    finding_id: finding.id,
    attempted_fix_id: fixId,
    attempted_commit_sha: commitSha,
    test_command: input.test_command.trim(),
    exit_code: input.exit_code,
    verdict: 'failed',
    failure_excerpt: input.failure_output.trim().slice(0, 400),
    output_digest: outputDigest,
    recorded_at: input.recorded_at,
  };
}

export function failuresForAttemptedFix(
  attempts: readonly VerificationAttempt[],
  attemptedFixId: string,
): VerificationAttempt[] {
  return attempts.filter((a) => a.attempted_fix_id === attemptedFixId && a.verdict === 'failed');
}

function asObj(v: unknown): Record<string, unknown> | null {
  if (!v || typeof v !== 'object' || Array.isArray(v)) return null;
  return v as Record<string, unknown>;
}

/** Derive structured [`VerificationAttempt`] records from server audit events
 *  (`verify_failed`), linking each failure to its attempted commit SHA while
 *  preserving the finding's reviewed side (OT-15.09). */
export function extractVerificationAttemptsFromEvents(
  finding: AnchoredFindingRecord,
  events: readonly FindingEvent[],
): VerificationAttempt[] {
  const attempts: VerificationAttempt[] = [];
  for (const ev of events) {
    if (ev.kind !== 'verify_failed') continue;
    const d = asObj(ev.detail);
    const commit = typeof d?.commit === 'string' && d.commit.trim()
      ? d.commit.trim()
      : (finding.linked_commit?.trim() || finding.revision);
    const reason = typeof d?.reason === 'string' && d.reason.trim()
      ? d.reason.trim()
      : 'linked test failed';
    const runner = typeof d?.runner === 'string' && d.runner.trim() ? d.runner.trim() : 'verify';
    const exitCode = typeof d?.exit_code === 'number' && d.exit_code !== 0 ? d.exit_code : 1;
    attempts.push(
      linkVerificationFailure(finding, {
        attempted_fix_id: `commit-${commit.slice(0, 12)}`,
        attempted_commit_sha: commit,
        test_command: finding.linked_test ? `${runner}: ${finding.linked_test}` : runner,
        exit_code: exitCode,
        failure_output: reason,
        recorded_at: ev.created_at,
      }),
    );
  }
  return attempts;
}

/** Extract real before-and-after verification behavior from server `verified`
 *  audit events when both baseline failure and fixed pass were recorded (OT-15.10). */
export function extractBeforeAfterFromEvents(
  events: readonly FindingEvent[],
): BeforeAfterBehavior | null {
  for (let i = events.length - 1; i >= 0; i--) {
    const ev = events[i];
    if (ev.kind !== 'verified') continue;
    const d = asObj(ev.detail);
    if (!d) continue;
    const beforeRev = typeof d.baseline_commit === 'string' ? d.baseline_commit.trim() : '';
    const beforeSummary = typeof d.baseline_summary === 'string' ? d.baseline_summary.trim() : '';
    const beforeCode = typeof d.baseline_exit_code === 'number' ? d.baseline_exit_code : null;
    const afterRev =
      (typeof d.verified_commit === 'string' && d.verified_commit.trim()) ||
      (typeof d.commit === 'string' && d.commit.trim()) ||
      '';
    const afterSummary =
      (typeof d.fixed_summary === 'string' && d.fixed_summary.trim()) ||
      (typeof d.evidence === 'string' && d.evidence.trim()) ||
      '';
    const afterCode = typeof d.fixed_exit_code === 'number' ? d.fixed_exit_code : 0;
    if (beforeRev && beforeSummary && beforeCode !== null && afterRev && afterSummary) {
      return {
        before_revision: beforeRev,
        before_behavior: beforeSummary,
        before_exit_code: beforeCode,
        after_revision: afterRev,
        after_behavior: afterSummary,
        after_exit_code: afterCode,
        verified_by: ev.actor,
        verified_at: ev.created_at,
      };
    }
  }
  return null;
}

// ---------------------------------------------------------------------------
// OT-15.10 — Show before-and-after behavior when marking a finding verified
// ---------------------------------------------------------------------------

export interface BeforeAfterBehavior {
  before_revision: string;
  before_behavior: string;
  before_exit_code: number;
  after_revision: string;
  after_behavior: string;
  after_exit_code: number;
  verified_by: string;
  verified_at: string;
}

export interface VerifiedFindingOutcome {
  finding: AnchoredFindingRecord;
  before_after: BeforeAfterBehavior;
}

export function markFindingVerifiedWithBehavior(
  finding: AnchoredFindingRecord,
  beforeAfter: BeforeAfterBehavior,
): VerifiedFindingOutcome {
  if (!beforeAfter.before_behavior.trim() || !beforeAfter.after_behavior.trim()) {
    throw new Error('Both before and after behavior descriptions are required.');
  }
  if (beforeAfter.before_behavior.trim() === beforeAfter.after_behavior.trim()) {
    throw new Error('Before and after behaviors must show an observable change.');
  }
  if (beforeAfter.before_exit_code === 0) {
    throw new Error('Before behavior must demonstrate a failing exit code.');
  }
  if (beforeAfter.after_exit_code !== 0) {
    throw new Error('After behavior must exit 0 to mark the finding verified.');
  }

  return {
    finding: { ...finding, decision: 'verified', linked_commit: beforeAfter.after_revision },
    before_after: { ...beforeAfter },
  };
}

// ---------------------------------------------------------------------------
// OT-15.23 — Include rejected alternative explanations in the evidence bundle
// ---------------------------------------------------------------------------

export interface RejectedAlternative {
  alternative_id: string;
  /** Finding ID this rejected alternative belongs to (OT-15.23). */
  finding_id?: string;
  /** Exact anchor (`path:line (side @ revision)`) so two findings at the same
   *  path and line keep distinct rejected explanations (OT-15.23). */
  anchor_ref?: string;
  hypothesis: string;
  rejection_reason: string;
  disproving_evidence: string;
  evaluated_by: string;
  evaluated_at: string;
}

export interface FindingEvidenceBundle {
  finding: AnchoredFindingRecord;
  primary_evidence: string[];
  rejected_alternatives: RejectedAlternative[];
  regression_tests: MinimalRegressionTest[];
  unsafe_fix_annotations: UnsafeFixAnnotation[];
  verification_attempts: VerificationAttempt[];
  before_after: BeforeAfterBehavior | null;
  fix_comparison: FixComparisonReport | null;
}

export function createRejectedAlternative(input: Omit<RejectedAlternative, 'alternative_id'>): RejectedAlternative {
  const hypothesis = input.hypothesis.trim();
  const reason = input.rejection_reason.trim();
  if (!hypothesis || !reason) {
    throw new Error('Rejected alternative requires hypothesis and rejection_reason.');
  }
  const scopeKey = `${input.finding_id ?? ''}|${input.anchor_ref ?? ''}`;
  const id = `alt-${stableDigestHex(`rej-alt:v1|${scopeKey}|${hypothesis}|${reason}|${input.disproving_evidence.trim()}`).slice(0, 12)}`;
  return {
    alternative_id: id,
    ...(input.finding_id ? { finding_id: input.finding_id } : {}),
    ...(input.anchor_ref ? { anchor_ref: input.anchor_ref } : {}),
    hypothesis,
    rejection_reason: reason,
    disproving_evidence: input.disproving_evidence.trim(),
    evaluated_by: input.evaluated_by.trim() || 'reviewer',
    evaluated_at: input.evaluated_at,
  };
}

export function buildEvidenceBundle(input: {
  finding: AnchoredFindingRecord;
  primary_evidence: string[];
  rejected_alternatives: RejectedAlternative[];
  regression_tests?: MinimalRegressionTest[];
  unsafe_fix_annotations?: UnsafeFixAnnotation[];
  verification_attempts?: VerificationAttempt[];
  before_after?: BeforeAfterBehavior | null;
  fix_comparison?: FixComparisonReport | null;
}): FindingEvidenceBundle {
  return {
    finding: { ...input.finding },
    primary_evidence: [...input.primary_evidence],
    rejected_alternatives: input.rejected_alternatives.map((a) => ({ ...a })),
    regression_tests: (input.regression_tests ?? []).map((t) => ({ ...t })),
    unsafe_fix_annotations: (input.unsafe_fix_annotations ?? []).map((u) => ({ ...u })),
    verification_attempts: (input.verification_attempts ?? []).map((v) => ({ ...v })),
    before_after: input.before_after ? { ...input.before_after } : null,
    fix_comparison: input.fix_comparison ?? null,
  };
}
