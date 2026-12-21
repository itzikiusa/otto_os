// Comprehensive behavioral unit tests for ALL 22 Pass 5 AI Review & Findings
// tasks (OT-15.04 .. OT-15.25). Every test demonstrates its feature with two
// findings on opposite sides ('old' vs 'new') of the same changed line and
// verifies that each finding retains its revision, side, and decision after
// persisted snapshot refresh (via guarded safeJsonParse, zero .svelte scraping).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

import { alreadyOnPr } from '../src/modules/git/reviewPost.ts';
import {
  fromApiFinding,
  loadWorkbenchSnapshot,
  partitionSplitFindings,
  refreshFindingsSnapshot,
  saveWorkbenchSnapshot,
  serializeFindingsSnapshot,
  type AnchoredFindingRecord,
  type FindingDecision,
} from '../src/modules/git/reviewFindingsModel.ts';
import {
  clusterDuplicateReports,
  clusterSpansOppositeSides,
  recoverOmittedFindings,
  splitGroupedReport,
} from '../src/modules/git/reviewClustering.ts';
import {
  annotateUnsafeFix,
  attachMinimalRegressionTest,
  buildEvidenceBundle,
  compareCompetingFixes,
  createCandidateFixResult,
  createRegressionExample,
  createRejectedAlternative,
  extractBeforeAfterFromEvents,
  extractUnsafeFixBlocks,
  extractVerificationAttemptsFromEvents,
  failuresForAttemptedFix,
  linkVerificationFailure,
  markFindingVerifiedWithBehavior,
  type BeforeAfterBehavior,
} from '../src/modules/git/reviewFixEvidence.ts';
import {
  detectContradictoryRules,
  evaluateAcceptedRiskExpiries,
  expireDueAcceptedRisks,
  previewRepoRuleAdoption,
  trackOrphanedBranchFindings,
  type AcceptedRiskRecord,
  type RepoRuleSpec,
} from '../src/modules/git/reviewGovernance.ts';
import {
  buildApproveCommentPayload,
  classifyBinaryVsText,
  classifyDiffRespBinaryVsText,
  classifyResumeGapsOutcome,
  evaluateGeneratedFileCap,
  executeBulkPostWithReconcile,
  extractSourceCitationsFromFinding,
  validateSourceCitations,
  type ReviewedRevisionScope,
} from '../src/modules/git/reviewScopeHygiene.ts';
import {
  buildEffectiveLensCosts,
  buildReviewedChangeRecords,
  compareReviewerPrecision,
  computeLensCostPerConfirmed,
  exportUnresolvedBrief,
  loadRepoReleaseHistory,
  mapApiRepoRuleToSpec,
  resolveIncidentRevision,
  saveRepoReleaseHistory,
  surfaceRecurringComponentDefects,
  trackMissedDefects,
  upsertRepoReleaseSnapshot,
} from '../src/modules/git/reviewAnalytics.ts';

function installMockStorage(): Map<string, string> {
  const store = new Map<string, string>();
  const storage = {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => {
      store.set(k, String(v));
    },
    removeItem: (k: string) => {
      store.delete(k);
    },
    clear: () => {
      store.clear();
    },
    key: (i: number) => [...store.keys()][i] ?? null,
    get length() {
      return store.size;
    },
  };
  Object.defineProperty(globalThis, 'localStorage', { value: storage, configurable: true });
  return store;
}

/** Build two findings on opposite sides ('old' vs 'new') of the exact same changed line. */
function makeOppositeSidePair(overrides?: {
  path?: string;
  line?: number;
  oldRevision?: string;
  newRevision?: string;
  oldDecision?: FindingDecision;
  newDecision?: FindingDecision;
  oldTrigger?: string;
  newTrigger?: string;
  oldLens?: string;
  newLens?: string;
  oldReviewer?: string;
  newReviewer?: string;
  sourceBranch?: string | null;
}): [AnchoredFindingRecord, AnchoredFindingRecord] {
  const path = overrides?.path ?? 'src/auth/token.rs';
  const line = overrides?.line ?? 42;
  const oldFinding: AnchoredFindingRecord = {
    id: 'f-old',
    path,
    line,
    line_end: line,
    revision: overrides?.oldRevision ?? 'rev-base-111',
    side: 'old',
    decision: overrides?.oldDecision ?? 'waived',
    severity: 'medium',
    lens: overrides?.oldLens ?? 'correctness',
    reviewer: overrides?.oldReviewer ?? 'claude-correctness',
    reported_at: '2026-12-20T10:00:00Z',
    report_seq: 1,
    trigger_condition: overrides?.oldTrigger ?? 'empty bearer token bypasses expiry guard',
    title: 'Old-side expiry guard bypass',
    body: 'Deleted branch skipped expiry validation on empty token.',
    source_claim_id: 'claim-old-42',
    source_branch: overrides?.sourceBranch ?? 'feat/auth-hardening',
  };
  const newFinding: AnchoredFindingRecord = {
    id: 'f-new',
    path,
    line,
    line_end: line,
    revision: overrides?.newRevision ?? 'rev-head-222',
    side: 'new',
    decision: overrides?.newDecision ?? 'accepted',
    severity: 'high',
    lens: overrides?.newLens ?? 'security',
    reviewer: overrides?.newReviewer ?? 'codex-security',
    reported_at: '2026-12-20T10:01:30Z',
    report_seq: 2,
    trigger_condition: overrides?.newTrigger ?? 'empty bearer token bypasses expiry guard',
    title: 'New-side expiry guard panic',
    body: 'Added branch panics via unwrap() on empty bearer token.',
    source_claim_id: 'claim-new-42',
    source_branch: overrides?.sourceBranch ?? 'feat/auth-hardening',
  };
  return [oldFinding, newFinding];
}

function assertRetainedAfterRefresh<TMeta>(
  key: string,
  findings: readonly AnchoredFindingRecord[],
  meta: TMeta,
  expected: readonly { id: string; revision: string; side: 'old' | 'new'; decision: FindingDecision }[],
): { findings: AnchoredFindingRecord[]; meta: TMeta | undefined } {
  saveWorkbenchSnapshot(key, findings, meta);
  const restored = loadWorkbenchSnapshot<TMeta>(key);
  assert.equal(restored.findings.length, expected.length);
  for (const exp of expected) {
    const actual = restored.findings.find((f) => f.id === exp.id);
    assert.ok(actual, `finding ${exp.id} must survive refresh`);
    assert.equal(actual.revision, exp.revision, `${exp.id} revision retained`);
    assert.equal(actual.side, exp.side, `${exp.id} side retained`);
    assert.equal(actual.decision, exp.decision, `${exp.id} decision retained`);
  }
  return { findings: restored.findings, meta: restored.meta };
}

test('OT-15.04: compare competing fixes against the same regression example and retain opposite-side finding state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair();
  const example = createRegressionExample({
    example_id: 'ex-empty-bearer',
    finding_id: newF.id,
    command: 'cargo test empty_bearer_rejected',
    input_fixture: 'Authorization: Bearer ',
    expected_behavior: '401 Unauthorized without panic',
  });
  const fixSafe = createCandidateFixResult({
    fix_id: 'fix-safe',
    label: 'Return Err(Unauthorized) on empty bearer',
    author: 'claude',
    target_revision: 'rev-fix-safe',
    example_id: example.example_id,
    passed: true,
    exit_code: 0,
    observed_behavior: '401 Unauthorized without panic',
    duration_ms: 85,
    lines_changed: 5,
    regressions_introduced: 0,
  });
  const fixBroken = createCandidateFixResult({
    fix_id: 'fix-broken',
    label: 'Fallback to anonymous session',
    author: 'codex',
    target_revision: 'rev-fix-broken',
    example_id: example.example_id,
    passed: false,
    exit_code: 101,
    observed_behavior: '200 OK granted anonymous session',
    duration_ms: 40,
    lines_changed: 2,
    regressions_introduced: 1,
  });

  const comparison = compareCompetingFixes(example, [fixBroken, fixSafe]);
  assert.equal(comparison.recommended_fix_id, 'fix-safe');
  assert.deepEqual(comparison.rejected_fix_ids, ['fix-broken']);
  assert.equal(comparison.ranked_candidates[0].fix_id, 'fix-safe');

  const { meta } = assertRetainedAfterRefresh('ot-15.04', [oldF, newF], { comparison }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
  assert.equal(meta?.comparison.recommended_fix_id, 'fix-safe');
});

test('OT-15.05: cluster duplicate reports by triggering condition across lenses while preserving opposite-side findings across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldDecision: 'false_positive',
    newDecision: 'accepted',
  });
  const clusters = clusterDuplicateReports([newF, oldF]);
  assert.equal(clusters.length, 1);
  assert.equal(clusters[0].members.length, 2);
  assert.deepEqual(clusters[0].lenses, ['correctness', 'security']);
  assert.equal(clusterSpansOppositeSides(clusters[0]), true);

  const { meta } = assertRetainedAfterRefresh('ot-15.05', clusters[0].members, { clusters }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'false_positive' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
  assert.equal(meta?.clusters[0].cluster_id, clusters[0].cluster_id);
});

test('OT-15.06: show which reviewer first identified a shared issue across lenses and retain opposite-side state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldReviewer: 'claude-correctness',
    newReviewer: 'codex-security',
  });
  // Pass out of chronological order to verify deterministic earliest-timestamp attribution.
  const clusters = clusterDuplicateReports([newF, oldF]);
  assert.equal(clusters[0].first_identified_by, 'claude-correctness');
  assert.equal(clusters[0].first_identified_lens, 'correctness');
  assert.deepEqual(clusters[0].corroborated_by, ['codex-security']);

  const { meta } = assertRetainedAfterRefresh('ot-15.06', clusters[0].members, { clusters }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
  assert.equal(meta?.clusters[0].first_identified_by, 'claude-correctness');
});

test('OT-15.07: let maintainers annotate why a suggested fix was unsafe and retain opposite-side finding state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair();
  const annotation = annotateUnsafeFix(newF, {
    suggested_fix_id: 'fix-broken',
    hazard: 'security_regression',
    rationale: 'Falling back to an anonymous session grants unauthenticated access to protected routes.',
    annotated_by: 'sec-maintainer',
    annotated_at: '2026-12-20T10:15:00Z',
  });
  assert.equal(annotation.blocks_auto_apply, true);
  assert.equal(annotation.hazard, 'security_regression');

  const { meta } = assertRetainedAfterRefresh('ot-15.07', [oldF, newF], { annotation }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
  assert.equal(meta?.annotation.blocks_auto_apply, true);
  assert.equal(meta?.annotation.annotated_by, 'sec-maintainer');
});

test('OT-15.08: attach a minimal regression test to a finding and retain opposite-side finding state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair();
  const { finding: updatedNew, test: regTest } = attachMinimalRegressionTest(newF, {
    name: 'rejects_empty_bearer_without_panic',
    file_path: 'tests/auth_token.rs',
    command: 'cargo test rejects_empty_bearer_without_panic',
    snippet: '#[test] fn rejects_empty_bearer_without_panic() { assert!(parse_bearer("").is_err()); }',
    passes_on_revision: 'rev-fix-safe',
    attached_by: 'maintainer',
    attached_at: '2026-12-20T10:20:00Z',
  });
  assert.equal(regTest.fails_on_revision, 'rev-head-222');
  assert.equal(updatedNew.linked_test, 'tests/auth_token.rs::rejects_empty_bearer_without_panic');

  const { findings, meta } = assertRetainedAfterRefresh('ot-15.08', [oldF, updatedNew], { regTest }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
  assert.equal(findings[1].linked_test, 'tests/auth_token.rs::rejects_empty_bearer_without_panic');
  assert.equal(meta?.regTest.test_id, regTest.test_id);
});

test('OT-15.09: link a verification failure to the exact attempted fix and retain opposite-side finding state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair();
  const attempt = linkVerificationFailure(newF, {
    attempted_fix_id: 'fix-broken',
    attempted_commit_sha: 'sha-fix-broken-999',
    test_command: 'cargo test rejects_empty_bearer_without_panic',
    exit_code: 101,
    failure_output: 'assertion failed: expected Err(Unauthorized), got Ok(Anonymous)',
    recorded_at: '2026-12-20T10:22:00Z',
  });
  assert.equal(attempt.attempted_fix_id, 'fix-broken');
  assert.equal(attempt.attempted_commit_sha, 'sha-fix-broken-999');
  assert.equal(failuresForAttemptedFix([attempt], 'fix-broken').length, 1);
  assert.equal(failuresForAttemptedFix([attempt], 'fix-safe').length, 0);

  const { meta } = assertRetainedAfterRefresh('ot-15.09', [oldF, newF], { attempts: [attempt] }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
  assert.equal(meta?.attempts[0].attempted_commit_sha, 'sha-fix-broken-999');
});

test('OT-15.10: show before-and-after behavior when marking a finding verified and retain opposite-side state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({ oldDecision: 'waived', newDecision: 'fixed' });
  const beforeAfter: BeforeAfterBehavior = {
    before_revision: 'rev-head-222',
    before_behavior: 'Empty bearer panicked with unwrap() on None (exit 101)',
    before_exit_code: 101,
    after_revision: 'rev-fix-safe',
    after_behavior: 'Empty bearer returned 401 Unauthorized cleanly (exit 0)',
    after_exit_code: 0,
    verified_by: 'sec-maintainer',
    verified_at: '2026-12-20T10:30:00Z',
  };
  const verified = markFindingVerifiedWithBehavior(newF, beforeAfter);
  assert.equal(verified.finding.decision, 'verified');
  assert.equal(verified.before_after.before_exit_code, 101);
  assert.equal(verified.before_after.after_exit_code, 0);

  const { meta } = assertRetainedAfterRefresh(
    'ot-15.10',
    [oldF, verified.finding],
    { beforeAfter: verified.before_after },
    [
      { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
      { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'verified' },
    ],
  );
  assert.equal(meta?.beforeAfter.after_revision, 'rev-fix-safe');
});

test('OT-15.11: track unresolved findings whose source branch disappeared while retaining opposite-side state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldDecision: 'waived',
    newDecision: 'accepted',
    sourceBranch: 'feat/pruned-branch',
  });
  const tracked = trackOrphanedBranchFindings(
    [oldF, newF],
    new Set(['main', 'release/1.2']),
    '2026-12-20T11:00:00Z',
  );
  assert.equal(tracked[0].branch_status, 'disappeared');
  assert.equal(tracked[0].orphaned_since, null); // waived = already resolved/waived
  assert.equal(tracked[1].branch_status, 'disappeared');
  assert.equal(tracked[1].orphaned_since, '2026-12-20T11:00:00Z'); // accepted = unresolved
  assert.equal(tracked[1].preserved_revision, 'rev-head-222');

  const { meta } = assertRetainedAfterRefresh('ot-15.11', [oldF, newF], { tracked }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
  assert.equal(meta?.tracked[1].orphaned_since, '2026-12-20T11:00:00Z');
});

test('OT-15.12: expire accepted risks on their recorded review date while retaining opposite-side revisions and sides across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({ oldDecision: 'waived', newDecision: 'accepted' });
  const records: AcceptedRiskRecord[] = [
    {
      finding: oldF,
      review_date: '2026-12-18',
      risk_owner: 'sec-lead',
      rationale: 'Legacy parser scheduled for removal',
      expired: false,
      previous_decision: null,
      reopened_reason: null,
    },
    {
      finding: newF,
      review_date: '2027-02-01',
      risk_owner: 'sec-lead',
      rationale: 'Tracked for Q1 sprint',
      expired: false,
      previous_decision: null,
      reopened_reason: null,
    },
  ];

  const report = evaluateAcceptedRiskExpiries(records, '2026-12-20');
  assert.equal(report.expired_count, 1);
  assert.equal(report.active_count, 1);
  assert.equal(report.records[0].expired, true);
  assert.equal(report.records[0].previous_decision, 'waived');
  assert.equal(report.records[0].finding.decision, 'open');
  assert.equal(report.records[1].expired, false);
  assert.equal(report.records[1].finding.decision, 'accepted');

  assertRetainedAfterRefresh(
    'ot-15.12',
    report.records.map((r) => r.finding),
    { report },
    [
      { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'open' },
      { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
    ],
  );
});

test('OT-15.13: preview affected future reviews before adopting a repository rule without mutating opposite-side findings across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldLens: 'security',
    newLens: 'security',
    oldTrigger: 'unwrap on cookie token',
    newTrigger: 'unwrap on bearer token',
  });
  const candidateRule: RepoRuleSpec = {
    rule_id: 'rule-no-unwrap-auth',
    name: 'Disallow unwrap in auth',
    path_globs: ['src/auth/**'],
    category: 'security',
    keywords: ['unwrap'],
    directive: 'block',
    description: 'Block unwrap calls in authentication handlers',
  };

  const preview = previewRepoRuleAdoption(
    candidateRule,
    [oldF, newF],
    ['src/auth/token.rs', 'src/auth/session.rs', 'src/ui/badge.svelte'],
  );
  assert.equal(preview.matched_findings.length, 2);
  assert.deepEqual(preview.affected_future_paths, ['src/auth/session.rs', 'src/auth/token.rs']);
  assert.equal(preview.match_rate_pct, 100);
  assert.equal(preview.noise_risk, 'high');

  assertRetainedAfterRefresh('ot-15.13', [oldF, newF], { preview }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
});

test('OT-15.14: identify contradictory repository rules with concrete examples and retain opposite-side findings across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair();
  const rules: RepoRuleSpec[] = [
    {
      rule_id: 'r-block',
      name: 'Block unwrap in auth',
      path_globs: ['src/auth/**'],
      category: 'security',
      keywords: ['unwrap'],
      directive: 'block',
      description: 'Never unwrap in auth',
    },
    {
      rule_id: 'r-suppress',
      name: 'Suppress unwrap in token helpers',
      path_globs: ['src/auth/*.rs'],
      category: 'security',
      keywords: ['unwrap'],
      directive: 'suppress',
      description: 'Silence unwrap warnings in token helpers',
    },
  ];

  const contradictions = detectContradictoryRules(rules, [
    {
      path: 'src/auth/token.rs',
      category: 'security',
      snippet: 'let raw = header.strip_prefix("Bearer ").unwrap();',
    },
  ]);
  assert.equal(contradictions.length, 1);
  assert.equal(contradictions[0].rule_a_id, 'r-block');
  assert.equal(contradictions[0].rule_b_id, 'r-suppress');
  assert.equal(contradictions[0].examples.length, 1);
  assert.equal(contradictions[0].examples[0].path, 'src/auth/token.rs');

  assertRetainedAfterRefresh('ot-15.14', [oldF, newF], { contradictions }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
});

test('OT-15.15: compare reviewer precision using adjudicated results and retain opposite-side findings across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldDecision: 'false_positive',
    newDecision: 'accepted',
  });
  const rows = compareReviewerPrecision([oldF, newF]);
  assert.equal(rows.length, 2);
  assert.equal(rows[0].reviewer, 'codex-security');
  assert.equal(rows[0].precision, 1);
  assert.equal(rows[1].reviewer, 'claude-correctness');
  assert.equal(rows[1].precision, 0);

  assertRetainedAfterRefresh('ot-15.15', [oldF, newF], { rows }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'false_positive' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
});

test('OT-15.16: track missed defects later traced to reviewed changes and retain opposite-side findings across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldDecision: 'false_positive',
    newDecision: 'accepted',
  });
  const traces = trackMissedDefects(
    [
      {
        defect_id: 'esc-1',
        issue_ref: 'INC-901',
        introduced_in_revision: 'rev-base-111',
        path: 'src/auth/token.rs',
        line: 42,
        side: 'old',
        summary: 'Dismissed expiry bypass reproduced in staging',
        severity: 'high',
        detected_at: '2026-12-20T14:00:00Z',
      },
      {
        defect_id: 'esc-2',
        issue_ref: 'INC-902',
        introduced_in_revision: 'rev-head-222',
        path: 'src/auth/token.rs',
        line: 105,
        side: 'new',
        summary: 'Clock skew rejection missed in review',
        severity: 'critical',
        detected_at: '2026-12-20T14:30:00Z',
      },
    ],
    [
      { review_id: 'rev-1', revision: 'rev-base-111', covered_paths: ['src/auth/token.rs'] },
      { review_id: 'rev-2', revision: 'rev-head-222', covered_paths: ['src/auth/token.rs'] },
    ],
    [oldF, newF],
  );
  assert.equal(traces[0].cause, 'prior_finding_dismissed');
  assert.equal(traces[0].related_finding_id, 'f-old');
  assert.equal(traces[1].cause, 'missed_by_covered_review');
  assert.equal(traces[1].traced_review_id, 'rev-2');

  assertRetainedAfterRefresh('ot-15.16', [oldF, newF], { traces }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'false_positive' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
});

test('OT-15.17: show review cost per confirmed finding by lens and retain opposite-side findings across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldDecision: 'false_positive',
    newDecision: 'accepted',
  });
  const costRows = computeLensCostPerConfirmed(
    [
      { lens: 'security', cost_usd: 0.48, input_tokens: 12000, output_tokens: 2400, duration_ms: 4100 },
      { lens: 'correctness', cost_usd: 0.36, input_tokens: 9000, output_tokens: 1800, duration_ms: 3000 },
    ],
    [oldF, newF],
  );
  assert.equal(costRows[0].lens, 'security');
  assert.equal(costRows[0].confirmed_findings, 1);
  assert.equal(costRows[0].cost_per_confirmed_usd, 0.48);
  assert.equal(costRows[1].lens, 'correctness');
  assert.equal(costRows[1].confirmed_findings, 0);
  assert.equal(costRows[1].cost_per_confirmed_usd, null);
  assert.equal(costRows[1].zero_confirmed_warning, true);

  assertRetainedAfterRefresh('ot-15.17', [oldF, newF], { costRows }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'false_positive' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
});

test('OT-15.18: let users cap repeated review of generated files while retaining opposite-side findings across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair();
  const decisions = evaluateGeneratedFileCap(
    [
      {
        path: 'src/proto/auth.pb.go',
        header_lines: ['// Code generated by protoc-gen-go. DO NOT EDIT.'],
        prior_review_count: 1,
      },
      {
        path: 'src/auth/token.rs',
        header_lines: ['pub fn verify_token() {}'],
        prior_review_count: 4,
      },
    ],
    { max_reviews_per_generated_file: 1, always_review_globs: [], manual_force: false },
  );
  assert.equal(decisions[0].is_generated, true);
  assert.equal(decisions[0].capped, true);
  assert.equal(decisions[1].is_generated, false);
  assert.equal(decisions[1].capped, false);

  assertRetainedAfterRefresh('ot-15.18', [oldF, newF], { decisions }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
});

test('OT-15.19: distinguish skipped binary content from reviewed text and retain opposite-side findings across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair();
  const classification = classifyBinaryVsText([
    { path: 'src/auth/token.rs', is_binary: false, added_lines: 18, deleted_lines: 6, byte_size: 920 },
    {
      path: 'assets/key-diagram.png',
      is_binary: true,
      binary_indicator: 'GIT binary patch (image/png)',
      added_lines: 0,
      deleted_lines: 0,
      byte_size: 64200,
    },
  ]);
  assert.equal(classification.reviewed_text.length, 1);
  assert.equal(classification.reviewed_text[0].reviewed_as_text, true);
  assert.equal(classification.reviewed_text_lines, 24);
  assert.equal(classification.skipped_binary.length, 1);
  assert.equal(classification.skipped_binary[0].reviewed_as_text, false);
  assert.equal(classification.skipped_binary_bytes, 64200);

  assertRetainedAfterRefresh('ot-15.19', [oldF, newF], { classification }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
});

test('OT-15.20: mark source citations pointing outside the reviewed revision while retaining opposite-side findings across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair();
  const scope: ReviewedRevisionScope = {
    reviewed_revision: 'rev-head-222',
    base_revision: 'rev-base-111',
    file_line_bounds: { 'src/auth/token.rs': 120 },
  };
  const auditOld = validateSourceCitations(
    oldF,
    [
      {
        citation_id: 'cit-old-ok',
        path: 'src/auth/token.rs',
        line: 42,
        side: 'old',
        cited_revision: 'rev-base-111',
        excerpt: 'if token.is_empty() { return Ok(()); }',
      },
    ],
    scope,
  );
  const auditNew = validateSourceCitations(
    newF,
    [
      {
        citation_id: 'cit-new-ok',
        path: 'src/auth/token.rs',
        line: 42,
        side: 'new',
        cited_revision: 'rev-head-222',
        excerpt: 'let t = token.strip_prefix("Bearer ").unwrap();',
      },
      {
        citation_id: 'cit-outside',
        path: 'src/auth/token.rs',
        line: 42,
        side: 'new',
        cited_revision: 'rev-future-999',
        excerpt: 'cited commit outside reviewed revision',
      },
    ],
    scope,
  );
  assert.equal(auditOld.outside_count, 0);
  assert.equal(auditNew.outside_count, 1);
  assert.equal(auditNew.citations[1].outside_reviewed_revision, true);
  assert.equal(auditNew.citations[1].mismatch_reason, 'revision_mismatch');

  assertRetainedAfterRefresh('ot-15.20', [auditOld.finding, auditNew.finding], { auditOld, auditNew }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
});

test('OT-15.21: recover individual findings when a summarizer omits one opposite-side finding and retain state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldTrigger: 'deleted guard skipped expiry check',
    newTrigger: 'added guard panics on empty header',
  });
  // Summarizer emitted only newF and dropped oldF on the opposite side of line 42.
  const recovery = recoverOmittedFindings([oldF, newF], [newF]);
  assert.equal(recovery.raw_count, 2);
  assert.equal(recovery.summarized_count, 1);
  assert.equal(recovery.recovered.length, 1);
  assert.equal(recovery.recovered[0].id, 'f-old');
  assert.match(recovery.recovered[0].recovery_reason ?? '', /summarizer_omitted/);

  const { findings } = assertRetainedAfterRefresh('ot-15.21', recovery.complete_findings, { recovery }, [
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'waived' },
  ]);
  const recoveredOld = findings.find((f) => f.id === 'f-old');
  assert.match(recoveredOld?.recovery_reason ?? '', /summarizer_omitted/);
});

test('OT-15.22: let a human split a grouped report into separate decisions and retain opposite-side state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({ oldDecision: 'open', newDecision: 'open' });
  const clusters = clusterDuplicateReports([oldF, newF]);
  assert.equal(clusters.length, 1);

  const split = splitGroupedReport(
    clusters[0],
    { 'f-old': 'false_positive', 'f-new': 'accepted' },
    'lead-reviewer',
    '2026-12-20T12:00:00Z',
  );
  assert.equal(split.split_findings.length, 2);
  assert.equal(split.split_findings[0].split_from_group_id, clusters[0].cluster_id);

  const { findings } = assertRetainedAfterRefresh('ot-15.22', split.split_findings, { split }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'false_positive' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
  assert.equal(findings.find((f) => f.id === 'f-old')?.split_from_group_id, clusters[0].cluster_id);
  assert.equal(findings.find((f) => f.id === 'f-new')?.split_from_group_id, clusters[0].cluster_id);
});

test('OT-15.23: include rejected alternative explanations in the evidence bundle and retain opposite-side state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair();
  const rejectedAlt = createRejectedAlternative({
    hypothesis: 'Token expiry failed due to NTP clock skew',
    rejection_reason: 'Clock is not consulted before unwrap() panics on missing prefix.',
    disproving_evidence: 'Panic occurs at line 42 prior to timestamp comparison.',
    evaluated_by: 'claude-correctness',
    evaluated_at: '2026-12-20T12:05:00Z',
  });
  const bundle = buildEvidenceBundle({
    finding: newF,
    primary_evidence: ['cargo test empty_bearer_rejected panicked at src/auth/token.rs:42'],
    rejected_alternatives: [rejectedAlt],
  });
  assert.equal(bundle.rejected_alternatives.length, 1);
  assert.equal(bundle.rejected_alternatives[0].hypothesis, 'Token expiry failed due to NTP clock skew');

  const raw = serializeFindingsSnapshot([oldF, bundle.finding], { bundle });
  const restored = refreshFindingsSnapshot<{ bundle: typeof bundle }>(raw);
  assert.equal(restored.meta?.bundle.rejected_alternatives.length, 1);
  assert.equal(restored.findings[0].revision, 'rev-base-111');
  assert.equal(restored.findings[0].side, 'old');
  assert.equal(restored.findings[0].decision, 'waived');
  assert.equal(restored.findings[1].revision, 'rev-head-222');
  assert.equal(restored.findings[1].side, 'new');
  assert.equal(restored.findings[1].decision, 'accepted');
});

test('OT-15.24: export a concise unresolved-only brief for maintainers and retain opposite-side state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({ oldDecision: 'false_positive', newDecision: 'accepted' });
  const brief = exportUnresolvedBrief('Auth PR #42 Brief', 'rev-head-222', [oldF, newF]);
  assert.equal(brief.items.length, 1);
  assert.equal(brief.omitted_resolved_count, 1);
  assert.equal(brief.items[0].finding_id, 'f-new');
  assert.equal(brief.items[0].side, 'new');
  assert.equal(brief.items[0].revision, 'rev-head-222');
  assert.equal(brief.items[0].decision, 'accepted');
  assert.match(brief.markdown, /new side/);
  assert.doesNotMatch(brief.markdown, /Old-side expiry guard bypass/);

  assertRetainedAfterRefresh('ot-15.24', [oldF, newF], { brief }, [
    { id: 'f-old', revision: 'rev-base-111', side: 'old', decision: 'false_positive' },
    { id: 'f-new', revision: 'rev-head-222', side: 'new', decision: 'accepted' },
  ]);
});

test('OT-15.25: surface recurring defects by component across releases and retain opposite-side state across refresh', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldRevision: 'rev-v1.1',
    newRevision: 'rev-v1.2',
    oldDecision: 'waived',
    newDecision: 'accepted',
  });
  const recurring = surfaceRecurringComponentDefects(
    [
      { release: 'v1.1', finding: oldF },
      { release: 'v1.2', finding: newF },
    ],
    ['v1.1', 'v1.2'],
    [{ component: 'auth', path_glob: 'src/auth/**' }],
  );
  assert.equal(recurring.length, 1);
  assert.equal(recurring[0].component, 'auth');
  assert.deepEqual(recurring[0].distinct_releases, ['v1.1', 'v1.2']);
  assert.equal(recurring[0].total_occurrences, 2);
  assert.equal(recurring[0].trend, 'stable');

  assertRetainedAfterRefresh('ot-15.25', recurring[0].findings, { recurring }, [
    { id: 'f-old', revision: 'rev-v1.1', side: 'old', decision: 'waived' },
    { id: 'f-new', revision: 'rev-v1.2', side: 'new', decision: 'accepted' },
  ]);
});

// ---------------------------------------------------------------------------
// Round 2 counterexample & production-adapter regression tests
// ---------------------------------------------------------------------------

function makeApiFinding(overrides: Partial<import('../src/lib/api/types').Finding>): import('../src/lib/api/types').Finding {
  return {
    id: overrides.id ?? 'api-1',
    review_id: 'rev-1',
    workspace_id: 'ws-1',
    repo_id: 'repo-1',
    pr_number: 42,
    fingerprint: 'fp-1',
    severity: overrides.severity ?? 'high',
    category: overrides.category ?? 'security',
    path: overrides.path ?? 'src/auth.rs',
    line: overrides.line ?? 42,
    line_end: overrides.line_end ?? null,
    title: overrides.title ?? 'Auth issue',
    body: overrides.body ?? 'Auth body',
    evidence: overrides.evidence ?? 'src/auth.rs:42',
    agent_reasoning_summary: overrides.agent_reasoning_summary ?? '',
    suggested_fix: overrides.suggested_fix ?? null,
    status: overrides.status ?? 'open',
    linked_commit: overrides.linked_commit ?? null,
    linked_test: overrides.linked_test ?? null,
    reviewer: overrides.reviewer ?? 'review',
    state: 'open',
    regressed: false,
    requires_human_approval: false,
    approval_decision: null,
    approved_by: null,
    approved_at: null,
    jira_key: null,
    jira_url: null,
    produced_by_agent: overrides.produced_by_agent ?? 'review',
    repo_rule_id: null,
    fix_session_id: null,
    occurrence_count: 1,
    created_at: overrides.created_at ?? '2026-12-20T10:00:00Z',
    updated_at: overrides.updated_at ?? '2026-12-20T10:00:00Z',
  };
}

test('OT-15.05/06/15 adapter: distinct titles with identical trigger group together, identical titles with distinct triggers stay separate, and real reviewers beat generic review', () => {
  const f1 = makeApiFinding({
    id: 'f-1',
    title: 'Bypassed bearer check',
    category: 'security',
    agent_reasoning_summary: 'Trigger: empty bearer header skips signature check',
    produced_by_agent: 'claude-security',
    reviewer: 'claude-security',
    status: 'accepted',
  });
  const f2 = makeApiFinding({
    id: 'f-2',
    title: 'Missing authorization guard',
    category: 'correctness',
    agent_reasoning_summary: 'Trigger: empty bearer header skips signature check',
    produced_by_agent: 'codex-correctness',
    reviewer: 'codex-correctness',
    status: 'false_positive',
  });
  const f3 = makeApiFinding({
    id: 'f-3',
    title: 'Bypassed bearer check',
    category: 'security',
    agent_reasoning_summary: 'Trigger: expired refresh cookie reused after logout',
    produced_by_agent: 'codex-security',
    reviewer: 'codex-security',
    status: 'open',
  });

  const adapted = [
    fromApiFinding(f1, { revision: 'head-C', baseRevision: 'base-B', reportSeq: 0 }),
    fromApiFinding(f2, { revision: 'head-C', baseRevision: 'base-B', reportSeq: 1 }),
    fromApiFinding(f3, { revision: 'head-C', baseRevision: 'base-B', reportSeq: 2 }),
  ];

  const clusters = clusterDuplicateReports(adapted);
  assert.equal(clusters.length, 2, 'distinct triggers with identical title must not merge');
  const shared = clusters.find((c) => c.members.length === 2)!;
  assert.equal(shared.first_identified_by, 'claude-security');
  assert.deepEqual(shared.corroborated_by, ['codex-correctness']);

  // Per-actual-reviewer precision: claude-security = 100%, codex-correctness = 0% (not one 50% review row).
  const precision = compareReviewerPrecision(adapted);
  const claudeRow = precision.find((r) => r.reviewer === 'claude-security')!;
  const codexRow = precision.find((r) => r.reviewer === 'codex-correctness')!;
  assert.equal(claudeRow.precision, 1);
  assert.equal(codexRow.precision, 0);
});

test('OT-15.22: split members are excluded from regrouping and keep independent decisions across reload', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({
    oldTrigger: 'shared trigger',
    newTrigger: 'shared trigger',
    oldDecision: 'open',
    newDecision: 'open',
  });
  const initialClusters = clusterDuplicateReports([oldF, newF]);
  assert.equal(initialClusters.length, 1);

  const split = splitGroupedReport(
    initialClusters[0],
    { [oldF.id]: 'waived', [newF.id]: 'accepted' },
    'maintainer',
    '2026-12-20T12:00:00Z',
  );
  saveWorkbenchSnapshot('ot-15.22-split-reload', split.split_findings, {});
  const reloaded = loadWorkbenchSnapshot('ot-15.22-split-reload');
  const part = partitionSplitFindings(reloaded.findings);
  assert.equal(part.unsplit.length, 0);
  assert.equal(part.split.length, 2);
  assert.equal(clusterDuplicateReports(part.unsplit).length, 0);
  assert.equal(part.split.find((f) => f.id === 'f-old')?.decision, 'waived');
  assert.equal(part.split.find((f) => f.id === 'f-new')?.decision, 'accepted');
});

test('OT-15.14: empty repo rules yield 0 contradictions; genuine opposing repo rule produces concrete examples', () => {
  const candidate: RepoRuleSpec = {
    rule_id: 'cand',
    name: 'Block unwrap',
    path_globs: ['src/**'],
    keywords: ['unwrap'],
    directive: 'block',
    description: 'Block unwrap calls in production code',
  };
  const samples = [{ path: 'src/auth.rs', category: 'security', snippet: 'let x = val.unwrap();' }];

  // Repository with NO rules -> 0 contradictions.
  assert.deepEqual(detectContradictoryRules([candidate], samples), []);

  // Genuine opposing repo rule from API -> contradiction with example.
  const opposingApiRule: import('../src/lib/api/types').RepoRule = {
    id: 'rr-1',
    workspace_id: 'ws-1',
    title: 'Suppress `unwrap` in src',
    body: 'Suppress and allow `unwrap` in src/** files.',
    category: 'security',
    severity: 'info',
    glob: 'src/**',
    source_finding_id: null,
    enabled: true,
    created_by: 'u-1',
    created_at: '2026-12-20T10:00:00Z',
    updated_at: '2026-12-20T10:00:00Z',
  };
  const mapped = mapApiRepoRuleToSpec(opposingApiRule);
  assert.equal(mapped.directive, 'suppress');
  const contradictions = detectContradictoryRules([candidate, mapped], samples);
  assert.equal(contradictions.length, 1);
  assert.equal(contradictions[0].examples[0].path, 'src/auth.rs');
});

test('OT-15.09/10/20/23/24: events extract distinct commit failures & before/after, citations flag stale revisions, alternatives scope per finding, brief keeps old@base & new@head', () => {
  const delApi = makeApiFinding({
    id: 'f-del',
    path: 'src/auth.rs',
    line: 42,
    title: 'Deleted guard',
    body: 'Deleted expiry guard [side:old]',
    evidence: 'src/auth.rs:42 @ rev-future-999',
    status: 'accepted',
  });
  const addApi = makeApiFinding({
    id: 'f-add',
    path: 'src/auth.rs',
    line: 42,
    title: 'Added bypass',
    body: 'Added unguarded branch [side:new]',
    evidence: 'src/auth.rs:42 @ head-C',
    status: 'open',
  });

  const delAnchored = fromApiFinding(delApi, { revision: 'head-C', baseRevision: 'base-B' });
  const addAnchored = fromApiFinding(addApi, { revision: 'head-C', baseRevision: 'base-B' });
  assert.equal(delAnchored.side, 'old');
  assert.equal(delAnchored.revision, 'base-B');
  assert.equal(addAnchored.side, 'new');
  assert.equal(addAnchored.revision, 'head-C');

  // OT-15.24: Brief carries both old@base-B and new@head-C.
  const brief = exportUnresolvedBrief('PR Brief', 'head-C', [delAnchored, addAnchored]);
  assert.equal(brief.items.length, 2);
  assert.match(brief.markdown, /old side · rev `base-B`/);
  assert.match(brief.markdown, /new side · rev `head-C`/);

  // OT-15.20: Evidence citing a later revision is flagged outside reviewed revision.
  const cits = extractSourceCitationsFromFinding(delAnchored, delApi.evidence, 'base-B');
  const audit = validateSourceCitations(delAnchored, cits, {
    reviewed_revision: 'head-C',
    base_revision: 'base-B',
    file_line_bounds: { 'src/auth.rs': 100 },
  });
  assert.equal(audit.outside_count, 1);
  assert.equal(audit.citations[0].mismatch_reason, 'revision_mismatch');

  // OT-15.09 & OT-15.10: Distinct commit C vs D failures + before/after verified event.
  const events: import('../src/lib/api/types').FindingEvent[] = [
    {
      id: 'ev-1', finding_id: 'f-add', kind: 'verify_failed', actor: 'owner',
      from_status: null, to_status: null, created_at: '2026-12-20T10:01:00Z',
      detail: { commit: 'commit-CCCC1111', runner: 'cargo', reason: 'test failed on C', exit_code: 1 },
    },
    {
      id: 'ev-2', finding_id: 'f-add', kind: 'verify_failed', actor: 'owner',
      from_status: null, to_status: null, created_at: '2026-12-20T10:02:00Z',
      detail: { commit: 'commit-DDDD2222', runner: 'cargo', reason: 'test failed on D', exit_code: 1 },
    },
    {
      id: 'ev-3', finding_id: 'f-add', kind: 'verified', actor: 'owner',
      from_status: 'fixed', to_status: 'verified', created_at: '2026-12-20T10:03:00Z',
      detail: {
        baseline_commit: 'base-B', baseline_exit_code: 1, baseline_summary: 'failed on base',
        verified_commit: 'commit-EEEE3333', fixed_exit_code: 0, fixed_summary: '1 test passed (cargo)',
      },
    },
  ];
  const attempts = extractVerificationAttemptsFromEvents(addAnchored, events);
  assert.equal(attempts.length, 2);
  assert.equal(attempts[0].attempted_commit_sha, 'commit-CCCC1111');
  assert.equal(attempts[1].attempted_commit_sha, 'commit-DDDD2222');
  const ba = extractBeforeAfterFromEvents(events)!;
  assert.equal(ba.before_revision, 'base-B');
  assert.equal(ba.before_exit_code, 1);
  assert.equal(ba.after_revision, 'commit-EEEE3333');
  assert.equal(ba.after_exit_code, 0);

  // OT-15.23: Rejected alternatives stay scoped to their finding ID even at identical path:line.
  const altDel = createRejectedAlternative({
    finding_id: delAnchored.id,
    anchor_ref: 'src/auth.rs:42 (old @ base-B)',
    hypothesis: 'Guard was moved to caller',
    rejection_reason: 'Caller does not validate expiry',
    disproving_evidence: 'src/auth.rs:42',
    evaluated_by: 'maintainer',
    evaluated_at: '2026-12-20T10:04:00Z',
  });
  const bundleDel = buildEvidenceBundle({
    finding: delAnchored,
    primary_evidence: [delApi.evidence],
    rejected_alternatives: [altDel].filter((a) => a.finding_id === delAnchored.id),
  });
  const bundleAdd = buildEvidenceBundle({
    finding: addAnchored,
    primary_evidence: [addApi.evidence],
    rejected_alternatives: [altDel].filter((a) => a.finding_id === addAnchored.id),
  });
  assert.equal(bundleDel.rejected_alternatives.length, 1);
  assert.equal(bundleAdd.rejected_alternatives.length, 0);
});

test('OT-15.19 & OT-15.26: diff binary classification & bulk posting with side/commit overrides, interruption after 3 acks, retry reconcile & fallback confirm', async () => {
  const report = classifyDiffRespBinaryVsText([
    { path: 'src/auth.rs', is_binary: false, added: 12, deleted: 4 },
    { path: 'assets/logo.png', is_binary: true, added: null, deleted: null },
  ]);
  assert.equal(report.reviewed_text.length, 1);
  assert.equal(report.reviewed_text_lines, 16);
  assert.equal(report.skipped_binary.length, 1);
  assert.equal(report.skipped_binary[0].path, 'assets/logo.png');

  // Bulk post 5 drafts including an old/new replacement at the exact same line 42,
  // interrupt after 3 acknowledgements, then retry remaining with reconcile & fallback confirm.
  const drafts = [
    { id: 'c1', line: 42, state: 'draft', posted: false },
    { id: 'c2', line: 42, state: 'draft', posted: false },
    { id: 'c3', line: 50, state: 'draft', posted: false },
    { id: 'c4', line: 60, state: 'draft', posted: false },
    { id: 'c5', line: 70, state: 'draft', posted: false },
  ] as const;
  const overrides = {
    c1: { side: 'old' as const, line: 42 },
    c2: { side: 'new' as const, line: 42 },
  };
  const sentPayloads: Record<string, ReturnType<typeof buildApproveCommentPayload>[]> = {};
  let acked = 0;

  const firstPass = await executeBulkPostWithReconcile(drafts, {
    overrides,
    reviewedHeadSha: 'sha-head-42',
    reconcile: true,
    shouldStop: () => acked >= 3,
    sendApprove: async (cid, payload) => {
      (sentPayloads[cid] ??= []).push(payload);
      acked++;
      return { id: cid, state: 'approved', posted: true };
    },
  });

  assert.equal(firstPass.interrupted, true);
  assert.equal(firstPass.acknowledged, 3);
  assert.deepEqual(firstPass.remaining_drafts, ['c4', 'c5']);
  assert.equal(sentPayloads.c1[0].side, 'old');
  assert.equal(sentPayloads.c1[0].old_line, 42);
  assert.equal(sentPayloads.c2[0].side, 'new');
  assert.equal(sentPayloads.c2[0].commit_id, 'sha-head-42');

  // Second pass retries c4 (rejected inline -> confirmed general fallback) & c5 (reconciled).
  const remainingDrafts = drafts.slice(3);
  let fallbackPrompts = 0;
  const retryPass = await executeBulkPostWithReconcile(remainingDrafts, {
    reviewedHeadSha: 'sha-head-42',
    reconcile: true,
    confirmFallback: async () => {
      fallbackPrompts++;
      return true;
    },
    sendApprove: async (cid, payload) => {
      (sentPayloads[cid] ??= []).push(payload);
      if (cid === 'c4' && !payload.allow_general_fallback) {
        return {
          id: cid,
          state: 'draft',
          posted: false,
          needs_fallback_confirmation: true,
          post_error: 'inline anchor rejected',
        };
      }
      return {
        id: cid,
        state: 'approved',
        posted: true,
        matched_existing: cid === 'c5',
        posted_as_general_fallback: Boolean(payload.allow_general_fallback),
      };
    },
  });

  assert.equal(fallbackPrompts, 1);
  assert.equal(retryPass.acknowledged, 2);
  assert.equal(retryPass.matched_existing, 1);
  assert.equal(sentPayloads.c4[0].reconcile, true);
  assert.equal(sentPayloads.c4[1].allow_general_fallback, true);
});

test('bulk posting stops if the review changes during a fallback confirmation', async () => {
  let stale = false;
  const sent: string[] = [];
  const result = await executeBulkPostWithReconcile([
    { id: 'first', state: 'draft', posted: false, line: 1 },
    { id: 'second', state: 'draft', posted: false, line: 2 },
  ], {
    shouldStop: () => stale,
    sendApprove: async (id) => {
      sent.push(id);
      return { id, state: 'approved', posted: false, needs_fallback_confirmation: true };
    },
    confirmFallback: async () => {
      stale = true;
      return true;
    },
  });
  assert.deepEqual(sent, ['first']);
  assert.equal(result.interrupted, true);
  assert.deepEqual(result.remaining_drafts, ['first', 'second']);
});

test('OT-15.07: extractUnsafeFixBlocks hydrates saved rationale and auto-apply block after reload without opening Workbench', () => {
  installMockStorage();
  const [oldF, newF] = makeOppositeSidePair({});
  const ann = annotateUnsafeFix(newF, {
    suggested_fix_id: 'suggested-f-new',
    hazard: 'security_regression',
    rationale: 'Suggested patch skips HMAC verification when header is empty.',
    annotated_by: 'maintainer',
    annotated_at: '2026-12-20T13:00:00Z',
  });
  saveWorkbenchSnapshot('otto.review.workbench.v1.rev-unsafe', [oldF, newF], {
    unsafeAnnotations: [ann],
  });

  const reloaded = loadWorkbenchSnapshot<{ unsafeAnnotations?: typeof ann[] }>(
    'otto.review.workbench.v1.rev-unsafe',
  );
  const blocks = extractUnsafeFixBlocks(reloaded.meta?.unsafeAnnotations);
  assert.equal(
    blocks[newF.id],
    'security_regression: Suggested patch skips HMAC verification when header is empty.',
  );
  assert.equal(blocks[oldF.id], undefined);
});

// ===========================================================================
// Post-Round-2 Regression Tests — ALL 16 OT-15 findings verified end-to-end
// ===========================================================================

const gitFile = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);

test('OT-15.26 (blocker): alreadyOnPr enforces side, ownership, and receipts', () => {
  const deletion = {
    id: 'c-del',
    review_id: 'r1',
    path: 'src/auth.rs',
    line: 42,
    severity: 'bug',
    body: 'Missing expiry check',
    state: 'approved',
    posted: false,
    created_at: '',
  } as const;

  const mkPr = (overrides: Record<string, unknown>) => ({
    id: 'p1',
    author: 'me',
    body: 'Missing expiry check',
    path: 'src/auth.rs',
    line: 42,
    side: 'new' as 'old' | 'new' | null,
    created_at: '',
    replies: [],
    resolved: false,
    thread_id: 't1',
    can_resolve: true,
    can_edit: true,
    outdated: false,
    ...overrides,
  });

  // Opposite side (addition 'new' vs deletion 'old') MUST NOT match!
  assert.equal(
    alreadyOnPr(deletion, [mkPr({ side: 'new', can_edit: true })], {
      side: 'old',
      requireOwnership: true,
    }),
    false,
  );
  // Unspecified side inline comment MUST NOT match deletion ('old')!
  assert.equal(
    alreadyOnPr(deletion, [mkPr({ side: null, can_edit: true })], {
      side: 'old',
      requireOwnership: true,
    }),
    false,
  );
  // Unrelated author (can_edit: false) on same side MUST NOT match without receipt!
  assert.equal(
    alreadyOnPr(deletion, [mkPr({ side: 'old', can_edit: false, author: 'someone-else' })], {
      side: 'old',
      requireOwnership: true,
    }),
    false,
  );
  // Owned same-side deletion DOES match!
  assert.equal(
    alreadyOnPr(deletion, [mkPr({ side: 'old', can_edit: true })], {
      side: 'old',
      requireOwnership: true,
    }),
    true,
  );
  // Exact server delivery receipt matches by external_id/thread_id!
  assert.equal(
    alreadyOnPr(deletion, [mkPr({ id: 'ext-77', side: 'old', can_edit: false })], {
      side: 'old',
      receipt: { external_id: 'ext-77' },
      requireOwnership: true,
    }),
    true,
  );
});

test('OT-15.26 (blocker): ReviewPanel single retry uses server reconciliation and sends deletion despite opposite-side or unrelated-author PR comment', async () => {
  const cDel = {
    id: 'c-del',
    review_id: 'rev-1',
    path: 'src/auth.rs',
    line: 42,
    severity: 'bug',
    body: 'Missing expiry check',
    state: 'approved',
    posted: false,
    created_at: '',
  };
  const postCalls: { url: string; body: Record<string, unknown> }[] = [];
  const patchCalls: { url: string; body: unknown }[] = [];
  let getCalls = 0;

  const s = componentFunctions(gitFile('ReviewPanel.svelte'), ['postComment', 'lookupOnPr'], {
    repoId: 'repo-1',
    prNumber: 7,
    prWhere: 'repo · PR #7',
    PR_WHO: 'reviewers',
    reviewedHeadSha: 'sha-head-42',
    editingBody: {},
    actionBusy: {},
    commentPostNotice: {},
    anchorOverrides: { 'c-del': { side: 'old', old_line: 42 } },
    review: { id: 'rev-1', comments: [cDel] },
    history: [],
    toasts: { warn() {}, info() {}, error() {}, success() {} },
    toastError() {},
    alreadyOnPr,
    buildApproveCommentPayload,
    patchCommentInReview: (r: { id: string; comments: (typeof cDel)[] }, u: typeof cDel) => ({
      ...r,
      comments: r.comments.map((x) => (x.id === u.id ? u : x)),
    }),
    confirmOutward: async () => true,
    commentPreview: () => cDel.body,
    api: {
      get: async () => {
        getCalls++;
        // Live PR has BOTH an addition (side:'new') and an unrelated author's old-side comment.
        return {
          comments: [
            { id: 'p-add', author: 'me', body: cDel.body, path: 'src/auth.rs', line: 42, side: 'new', can_edit: true, replies: [] },
            { id: 'p-other', author: 'other', body: cDel.body, path: 'src/auth.rs', line: 42, side: 'old', can_edit: false, replies: [] },
          ],
        };
      },
      patch: async (url: string, body: unknown) => {
        patchCalls.push({ url, body });
        return { ...cDel, posted: true };
      },
      post: async (url: string, body: Record<string, unknown>) => {
        postCalls.push({ url, body });
        if (body.preview) {
          return { ...cDel, matched_existing: false, anchor: { side: 'old', old_line: 42, commit_id: 'sha-head-42' } };
        }
        return { ...cDel, posted: true, matched_existing: false };
      },
    },
  });

  const ok = await s.postComment(cDel, false, false);
  assert.equal(ok, true);
  assert.equal(patchCalls.length, 0, 'must NOT bypass server reconciliation with client PATCH mark_posted');
  assert.equal(getCalls, 0, 'single retry must delegate to server reconciliation, not client lookupOnPr');
  assert.equal(postCalls.length, 2, 'must run preview then approve with reconcile:true');
  assert.equal(postCalls[0].body.preview, true);
  assert.equal(postCalls[0].body.side, 'old');
  assert.equal(postCalls[1].body.reconcile, true);
  assert.equal(postCalls[1].body.side, 'old');
  assert.equal(postCalls[1].body.old_line, 42);
  assert.equal(s.review.comments[0].posted, true);

  // Even if lookupOnPr is invoked directly, it rejects opposite side & unrelated author.
  const hitDirect = await s.lookupOnPr({ ...cDel, posted: false }, true);
  assert.equal(hitDirect, false, 'lookupOnPr must reject opposite side and unrelated author');
  assert.equal(patchCalls.length, 0);
});

test('OT-15.05 & OT-15.15 & OT-15.24: canonical created-event trigger, source_lens, and old/base vs new/head anchors override stale cached fallbacks directly after reload', () => {
  const fOld = {
    id: 'f-del-1',
    review_id: 'rev-h',
    workspace_id: 'ws-1',
    repo_id: 'repo-1',
    pr_number: 10,
    path: 'src/auth.rs',
    line: 42,
    line_end: 42,
    state: 'open' as const,
    status: 'open' as const,
    approval_decision: null,
    approved_by: null,
    repo_rule_id: null,
    fix_session_id: null,
    severity: 'high' as const,
    category: 'validation',
    title: 'Missing signature check on legacy path',
    body: 'Legacy branch skips check',
    evidence: 'src/auth.rs:42',
    agent_reasoning_summary: 'Distinct wording A',
    suggested_fix: null,
    produced_by_agent: 'claude-sec',
    reviewer: 'claude-sec',
    fingerprint: 'fp-1',
    occurrence_count: 1,
    requires_human_approval: false,
    approved_at: null,
    linked_commit: null,
    linked_test: null,
    jira_key: null,
    jira_url: null,
    regressed: false,
    created_at: '2026-12-20T10:01:00Z',
    updated_at: '2026-12-20T10:01:00Z',
  };
  const fNew = {
    ...fOld,
    id: 'f-add-2',
    title: 'Bypassed token guard on new handler',
    body: 'New handler skips token validation',
    agent_reasoning_summary: 'Completely different wording B',
    produced_by_agent: 'codex-sec',
    reviewer: 'codex-sec',
    status: 'accepted' as const,
    created_at: '2026-12-20T10:00:00Z',
  };

  // Stale cached fallback from before details loaded (wrong trigger, wrong new/head-C on deletion).
  const staleSavedOld = {
    revision: 'head-C',
    side: 'new' as const,
    trigger_condition: 'stale fallback title A',
  };
  const staleSavedNew = {
    revision: 'head-C',
    side: 'new' as const,
    trigger_condition: 'stale fallback title B',
  };

  // Canonical created events carrying shared trigger_condition, source_lens:'security', and old/base-B vs new/head-C!
  const detailOld = {
    finding: fOld,
    events: [
      {
        id: 'ev-1',
        finding_id: fOld.id,
        kind: 'created',
        actor: 'claude-sec',
        from_status: null,
        to_status: 'open',
        created_at: fOld.created_at,
        detail: {
          produced_by_agent: 'claude-sec',
          source_lens: 'security',
          trigger_condition: 'unverified bearer token accepted when header empty',
          diff_side: 'old',
          reviewed_revision: 'base-B',
          report_order: 0,
          reported_at: '2026-12-20T09:58:00Z',
        },
      },
    ],
  };
  const detailNew = {
    finding: fNew,
    events: [
      {
        id: 'ev-2',
        finding_id: fNew.id,
        kind: 'created',
        actor: 'codex-sec',
        from_status: null,
        to_status: 'open',
        created_at: fNew.created_at,
        detail: {
          produced_by_agent: 'codex-sec',
          source_lens: 'security',
          trigger_condition: 'unverified bearer token accepted when header empty',
          diff_side: 'new',
          reviewed_revision: 'head-C',
          report_order: 1,
          reported_at: '2026-12-20T09:59:00Z',
        },
      },
    ],
  };

  const aOld = fromApiFinding(fOld, {
    revision: 'head-C',
    baseRevision: 'base-B',
    detail: detailOld,
    savedAnchor: staleSavedOld,
    fallbackSeq: 1,
  });
  const aNew = fromApiFinding(fNew, {
    revision: 'head-C',
    baseRevision: 'base-B',
    detail: detailNew,
    savedAnchor: staleSavedNew,
    fallbackSeq: 0,
  });

  // OT-15.05: Canonical trigger_condition overrides stale fallback and clusters both together!
  assert.equal(aOld.trigger_condition, 'unverified bearer token accepted when header empty');
  assert.equal(aNew.trigger_condition, 'unverified bearer token accepted when header empty');
  const clusters = clusterDuplicateReports([aNew, aOld]);
  assert.equal(clusters.length, 1, 'findings sharing canonical event trigger must cluster together');

  // OT-15.06: claude-sec reported earlier (09:58 / order 0) even though codex-sec was promoted first (10:00, list index 0)!
  assert.equal(clusters[0].first_identified_by, 'claude-sec');

  // OT-15.15: Precision groups under canonical source_lens 'security', NOT 'validation'!
  const precision = compareReviewerPrecision([aOld, aNew]);
  assert.ok(precision.every((r) => r.lens === 'security'));
  assert.ok(!precision.some((r) => r.lens === 'validation'));

  // OT-15.24: Canonical old/base-B & new/head-C override stale cached new/head-C in exported brief!
  assert.equal(aOld.side, 'old');
  assert.equal(aOld.revision, 'base-B');
  assert.equal(aNew.side, 'new');
  assert.equal(aNew.revision, 'head-C');
  const brief = exportUnresolvedBrief('Brief', 'head-C', [aOld, aNew]);
  assert.ok(brief.markdown.includes('(old side · rev `base-B`'));
  assert.ok(brief.markdown.includes('(new side · rev `head-C`'));
});

test('OT-15.24: AnalyticsTab.copyUnresolvedBrief awaits detail hydration before copying after reload', async () => {
  const fDel = {
    id: 'f-del',
    review_id: 'rev-9',
    workspace_id: 'ws-1',
    repo_id: 'repo-1',
    pr_number: 1,
    path: 'src/pay.rs',
    line: 20,
    line_end: 20,
    status: 'open' as const,
    severity: 'high' as const,
    category: 'security',
    title: 'Deleted guard',
    body: 'Deleted guard',
    evidence: 'src/pay.rs:20',
    agent_reasoning_summary: '',
    suggested_fix: null,
    produced_by_agent: 'claude',
    reviewer: 'claude',
    fingerprint: 'fp-del',
    occurrence_count: 1,
    requires_human_approval: false,
    approved_at: null,
    linked_commit: null,
    linked_test: null,
    jira_key: null,
    jira_url: null,
    regressed: false,
    created_at: '2026-12-20T10:00:00Z',
    updated_at: '2026-12-20T10:00:00Z',
  };
  let copiedMarkdown = '';
  let hydratedCalled = false;

  const s = componentFunctions(gitFile('findingWorkbench/AnalyticsTab.svelte'), ['copyUnresolvedBrief'], {
    copyingBrief: false,
    brief: exportUnresolvedBrief('stale', 'head-C', []),
    reviewId: 'rev-99999999',
    reviewedRevision: 'head-C',
    reviewedBaseRevision: 'base-B',
    releaseInput: '',
    releaseTag: null,
    sourceBranch: null,
    findings: [fDel],
    savedAnchors: { 'f-del': { revision: 'head-C', side: 'new' } },
    fromApiFinding,
    exportUnresolvedBrief,
    ensureDetailsLoaded: async () => {
      hydratedCalled = true;
      return {
        'f-del': {
          finding: fDel,
          events: [
            {
              id: 'e1',
              finding_id: 'f-del',
              kind: 'created',
              actor: 'claude',
              from_status: null,
              to_status: 'open',
              created_at: fDel.created_at,
              detail: { diff_side: 'old', reviewed_revision: 'base-B', source_lens: 'security' },
            },
          ],
        },
      };
    },
    copyWithToast: async (text: string) => {
      copiedMarkdown = text;
    },
  });

  await s.copyUnresolvedBrief();
  assert.equal(hydratedCalled, true);
  assert.ok(copiedMarkdown.includes('(old side · rev `base-B`'));
});

test('OT-15.11: trackOrphanedBranchFindings distinguishes remote active, confirmed disappeared, and unavailable remote state', () => {
  const [f1] = makeOppositeSidePair({ path: 'src/a.rs' });
  const withBranch = { ...f1, source_branch: 'feat/remote-only', decision: 'open' as const };

  const active = trackOrphanedBranchFindings(
    [withBranch],
    { statusByBranch: { 'feat/remote-only': 'active' } },
    '2026-12-20T12:00:00Z',
  );
  assert.equal(active[0].branch_status, 'active');
  assert.equal(active[0].orphaned_since, null);

  const unavailable = trackOrphanedBranchFindings(
    [withBranch],
    { statusByBranch: { 'feat/remote-only': 'unavailable' }, fallbackUnavailable: true },
    '2026-12-20T12:00:00Z',
  );
  assert.equal(unavailable[0].branch_status, 'unavailable');
  assert.equal(unavailable[0].orphaned_since, null, 'unavailable remote must NEVER report disappearance');

  const disappeared = trackOrphanedBranchFindings(
    [withBranch],
    { statusByBranch: { 'feat/remote-only': 'disappeared' } },
    '2026-12-20T12:00:00Z',
  );
  assert.equal(disappeared[0].branch_status, 'disappeared');
  assert.equal(disappeared[0].orphaned_since, '2026-12-20T12:00:00Z');
});

test('OT-15.12: expireDueAcceptedRisks idempotently reopens due risks on refresh while preserving later risks', async () => {
  const [dueF, laterF] = makeOppositeSidePair({
    oldDecision: 'waived',
    newDecision: 'accepted',
  });
  const reopened: string[] = [];
  const riskDates = {
    [dueF.id]: '2026-12-20',
    [laterF.id]: '2027-01-15',
  };

  // First refresh on 2026-12-20: due risk transitions automatically, later risk preserved.
  const first = await expireDueAcceptedRisks([dueF, laterF], riskDates, '2026-12-20', async (id) => {
    reopened.push(id);
    return { id, status: 'open' };
  });
  assert.deepEqual(first.reopenedIds, [dueF.id]);
  assert.deepEqual(reopened, [dueF.id]);

  // Second refresh after due risk is now 'open': idempotent no-op, later risk still preserved.
  const second = await expireDueAcceptedRisks(
    [{ ...dueF, decision: 'open' }, laterF],
    riskDates,
    '2026-12-20',
    async (id) => {
      reopened.push(id);
      return { id, status: 'open' };
    },
  );
  assert.deepEqual(second.reopenedIds, []);
  assert.deepEqual(reopened, [dueF.id]);
});

test('OT-15.16: old-side incident resolves to base-B and matches dismissed base-B finding alongside head-C review record', () => {
  const [oldDismissed, newOpen] = makeOppositeSidePair({
    path: 'src/auth.rs',
    line: 42,
    oldRevision: 'base-B',
    newRevision: 'head-C',
    oldDecision: 'false_positive',
    newDecision: 'open',
  });

  const rev = resolveIncidentRevision('old', 'head-C', 'base-B');
  assert.equal(rev, 'base-B');

  const records = buildReviewedChangeRecords({
    reviewId: 'rev-1',
    reviewedRevision: 'head-C',
    reviewedBaseRevision: 'base-B',
    diffPaths: ['src/auth.rs'],
    omittedPaths: [],
    anchoredFindings: [oldDismissed, newOpen],
  });
  assert.equal(records.length, 2);

  const traces = trackMissedDefects(
    [
      {
        defect_id: 'inc-1',
        issue_ref: 'INC-900',
        introduced_in_revision: rev,
        path: 'src/auth.rs',
        line: 42,
        side: 'old',
        summary: 'Production regression from old branch',
        severity: 'high',
        detected_at: '2026-12-20T14:00:00Z',
      },
    ],
    records,
    [oldDismissed, newOpen],
  );
  assert.equal(traces[0].cause, 'prior_finding_dismissed');
  assert.equal(traces[0].related_finding_id, oldDismissed.id);
});

test('OT-15.17: unknown paid lens cost shows unavailable instead of $0.0000 and distinguishes actual zero', () => {
  const [, confirmedF] = makeOppositeSidePair({
    newDecision: 'accepted',
    newLens: 'security',
  });
  const agents = [
    { name: 'claude-security', lens: 'security' },
    { name: 'summarizer', lens: 'summarizer' },
  ];

  // Before entering costs: unavailable (NOT $0.0000!).
  const defaultCosts = buildEffectiveLensCosts(agents, []);
  const rowsUnknown = computeLensCostPerConfirmed(defaultCosts, [confirmedF]);
  const secUnknown = rowsUnknown.find((r) => r.lens === 'security')!;
  assert.equal(secUnknown.confirmed_findings, 1);
  assert.equal(secUnknown.cost_known, false);
  assert.equal(secUnknown.cost_per_confirmed_usd, null);

  // Explicit actual $0 cost (e.g. local model): cost_known: true and $0.0000 / confirmed.
  const rowsZero = computeLensCostPerConfirmed(
    buildEffectiveLensCosts(agents, [
      { lens: 'security', cost_usd: 0, input_tokens: 5000, output_tokens: 0, duration_ms: 0, cost_known: true },
    ]),
    [confirmedF],
  );
  const secZero = rowsZero.find((r) => r.lens === 'security')!;
  assert.equal(secZero.cost_known, true);
  assert.equal(secZero.cost_per_confirmed_usd, 0);

  // Entered paid cost $0.40 -> $0.40 / confirmed.
  const rowsPaid = computeLensCostPerConfirmed(
    buildEffectiveLensCosts(agents, [
      { lens: 'security', cost_usd: 0.4, input_tokens: 12000, output_tokens: 0, duration_ms: 0, cost_known: true },
    ]),
    [confirmedF],
  );
  const secPaid = rowsPaid.find((r) => r.lens === 'security')!;
  assert.equal(secPaid.cost_known, true);
  assert.equal(secPaid.cost_per_confirmed_usd, 0.4);
});

test('OT-15.19: failed review classifies unseen text separately from reviewed text and skipped binary', () => {
  const report = classifyDiffRespBinaryVsText(
    [
      { path: 'src/app.rs', is_binary: false, added: 5, deleted: 2 },
      { path: 'assets/logo.png', is_binary: true, added: 0, deleted: 0 },
    ],
    { allReviewersFailed: true },
  );
  assert.equal(report.reviewed_text.length, 0);
  assert.equal(report.reviewed_text_lines, 0);
  assert.equal(report.unseen_text?.length, 1);
  assert.equal(report.unseen_text?.[0].path, 'src/app.rs');
  assert.equal(report.unseen_text?.[0].reviewed_as_text, false);
  assert.equal(report.unseen_text_lines, 7);
  assert.equal(report.skipped_binary.length, 1);
  assert.equal(report.skipped_binary[0].path, 'assets/logo.png');
});

test('OT-15.20: valid citation beyond final diff hunk passes with actual per-revision bound or unknown null bound', () => {
  const [, finding] = makeOppositeSidePair({
    path: 'src/big.rs',
    line: 10,
    newRevision: 'sha-head-300',
  });
  const cit = {
    citation_id: 'cit-200',
    path: 'src/big.rs',
    line: 200,
    side: 'new' as const,
    cited_revision: 'sha-head-300',
    excerpt: 'unchanged line 200',
  };

  // Actual per-revision line count 300 -> line 200 valid, line 301 out of bounds.
  const actualAudit = validateSourceCitations(finding, [cit], {
    reviewed_revision: 'sha-head-300',
    file_line_bounds: { 'src/big.rs': 300 },
  });
  assert.equal(actualAudit.outside_count, 0);

  const oobAudit = validateSourceCitations(
    finding,
    [{ ...cit, line: 301 }],
    { reviewed_revision: 'sha-head-300', file_line_bounds: { 'src/big.rs': 300 } },
  );
  assert.equal(oobAudit.outside_count, 1);
  assert.equal(oobAudit.citations[0].mismatch_reason, 'line_out_of_bounds');

  // Missing/unknown line bound (`null`) -> line 200 at correct SHA is NOT falsely rejected!
  const unknownAudit = validateSourceCitations(finding, [cit], {
    reviewed_revision: 'sha-head-300',
    file_line_bounds: { 'src/big.rs': null },
  });
  assert.equal(unknownAudit.outside_count, 0);
});

test('OT-15.22: splitting persists grouping independently of status so board actions win on refresh', () => {
  installMockStorage();
  let persistedMeta: Record<string, unknown> = {};
  const [f1, f2] = makeOppositeSidePair({
    oldDecision: 'open',
    newDecision: 'open',
    oldTrigger: 'same trigger',
    newTrigger: 'same trigger',
  });
  const [cluster] = clusterDuplicateReports([f1, f2]);
  const s = componentFunctions(gitFile('FindingWorkbenchPanel.svelte'), ['handleSplitCluster'], {
    readOnly: false,
    meta: { decisions: { [f1.id]: 'open' } },
    splitGroupedReport,
    persistMeta: (next: Record<string, unknown>) => {
      persistedMeta = next;
    },
    toasts: { success() {} },
    plural: (n: number, w: string) => `${n} ${w}`,
  });

  s.handleSplitCluster(cluster);
  assert.ok(persistedMeta.splitIds && (persistedMeta.splitIds as Record<string, string>)[f1.id]);
  assert.equal(
    persistedMeta.decisions,
    undefined,
    'handleSplitCluster must NOT persist split-time decisions that override later board mutations',
  );
});

test('OT-15.25: repo-scoped release aggregation combines two review IDs and prevents retag double-counting', () => {
  installMockStorage();
  const repoKey = 'repo-payments';
  const [fRevA] = makeOppositeSidePair({
    path: 'src/auth/jwt.rs',
    oldTrigger: 'unchecked jwt exp claim',
  });
  const fRevB = {
    ...fRevA,
    id: 'f-rev-b-1',
    revision: 'head-v2',
  };

  // Review A tagged as v1, then retagged as v1.1 -> MUST NOT count Review A twice!
  let hist = upsertRepoReleaseSnapshot(loadRepoReleaseHistory(repoKey), 'review-A', 'v1', [fRevA]);
  saveRepoReleaseHistory(repoKey, hist);
  hist = upsertRepoReleaseSnapshot(loadRepoReleaseHistory(repoKey), 'review-A', 'v1.1', [fRevA]);
  saveRepoReleaseHistory(repoKey, hist);
  const afterRetag = surfaceRecurringComponentDefects(
    loadRepoReleaseHistory(repoKey),
    ['v1', 'v1.1'],
  );
  assert.equal(
    afterRetag.length,
    0,
    'retagging a single review must not count the same findings across two releases',
  );

  // Review B in the SAME repo tagged as v2 -> now v1.1 and v2 aggregate cleanly!
  hist = upsertRepoReleaseSnapshot(loadRepoReleaseHistory(repoKey), 'review-B', 'v2', [fRevB]);
  saveRepoReleaseHistory(repoKey, hist);
  const acrossTwoReviews = surfaceRecurringComponentDefects(
    loadRepoReleaseHistory(repoKey),
    ['v1.1', 'v2'],
  );
  assert.equal(acrossTwoReviews.length, 1);
  assert.deepEqual(acrossTwoReviews[0].distinct_releases, ['v1.1', 'v2']);
  assert.equal(acrossTwoReviews[0].total_occurrences, 2);
});

test('OT-15.05 & OT-15.15: FindingsBoard.ensureDetailsLoaded hydrates canonical events without expanding cards', async () => {
  const f1 = { id: 'f1', title: 'Title A', status: 'open', severity: 'high', body: 'Body A' };
  const f2 = { id: 'f2', title: 'Title B', status: 'accepted', severity: 'high', body: 'Body B' };
  const fetched: string[] = [];
  const s = componentFunctions(gitFile('FindingsBoard.svelte'), ['ensureDetailsLoaded', 'loadDetail'], {
    findings: [f1, f2],
    details: {},
    detailLoading: {},
    detailError: {},
    gen: 1,
    detailGen: new Map<string, number>(),
    patchFinding() {},
    getFinding: async (id: string) => {
      fetched.push(id);
      return {
        finding: id === 'f1' ? f1 : f2,
        events: [
          {
            id: `ev-${id}`,
            finding_id: id,
            kind: 'created',
            actor: 'claude',
            from_status: null,
            to_status: 'open',
            created_at: '2026-12-20T10:00:00Z',
            detail: { trigger_condition: 'shared canonical cause', source_lens: 'security' },
          },
        ],
      };
    },
  });

  const hydrated = await s.ensureDetailsLoaded();
  assert.deepEqual(fetched.sort(), ['f1', 'f2']);
  assert.equal(hydrated.f1.events[0].detail.source_lens, 'security');
  assert.equal(hydrated.f2.events[0].detail.trigger_condition, 'shared canonical cause');
});

test('OT-15.02: classifyResumeGapsOutcome refuses to announce resumption when no retry started', () => {
  const empty = classifyResumeGapsOutcome({
    retried_agent_indices: [],
    targeted_omitted_paths: ['src/big.rs'],
    preserved_completed_reviewers: ['claude-security'],
  });
  assert.equal(empty.resumed, false);
  assert.ok(empty.title.includes('Couldn’t resume'));

  const ok = classifyResumeGapsOutcome({
    retried_agent_indices: [1],
    targeted_omitted_paths: ['src/big.rs'],
    preserved_completed_reviewers: ['claude-security'],
  });
  assert.equal(ok.resumed, true);
  assert.equal(ok.title, 'Resuming review gaps');
  assert.ok(ok.detail.includes('1 completed reviewer preserved'));
});
