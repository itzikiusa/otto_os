// Pass 5 Security Report Quality — Sanitized export preview, repository-move
// evidence links, policy threshold comparison, decisive CI exceptions,
// independent reviewer confidence & internal remediation guidance
// (OT-18.20 .. OT-18.25).

import {
  detectDuplicateLinks,
  isPolicySuppressed,
  traceRefForFinding,
  type ReportScanInput,
  type ReportTraceRef,
} from './reportQualityTypes.ts';

export * from './reportQualitySanitizedExport.ts';
export * from './reportQualityGuidance.ts';

// ---------------------------------------------------------------------------
// OT-18.21: Keep evidence links valid after moving a repository
// ---------------------------------------------------------------------------

export interface RepoMoveMapping {
  old_root: string;
  new_root: string;
  old_repo_uri?: string | null;
  new_repo_uri?: string | null;
}

export interface RelocatedEvidenceLink {
  trace: ReportTraceRef;
  original_root: string;
  relocated_root: string;
  relative_path: string;
  line: number | null;
  relocated_repo_uri: string | null;
  permalink: string | null;
  relocated_step_paths: string[];
  valid: boolean;
}

function normDir(raw: string): string {
  return raw.replace(/\/+$/, '');
}

/**
 * Resolve verified/configured repository move mappings BEFORE filtering
 * `scannedRoots` against the current project's authorized `projectRoots`
 * (OT-18.21). A relocated root is returned ONLY if its destination is present
 * in `projectRoots`, strictly retaining current project authorization.
 */
export function resolveAuthorizedTraceRoots(
  scannedRoots: readonly string[],
  projectRoots: readonly string[],
  mappings: readonly RepoMoveMapping[],
): (string | null)[] {
  const allowedByNorm = new Map<string, string>();
  for (const r of projectRoots) {
    allowedByNorm.set(normDir(r), r);
  }
  return scannedRoots.map((orig) => {
    const origNorm = normDir(orig);
    if (allowedByNorm.has(origNorm)) {
      return allowedByNorm.get(origNorm)!;
    }
    const mapped = mappings.find((m) => normDir(m.old_root) === origNorm);
    if (mapped) {
      const newNorm = normDir(mapped.new_root);
      if (allowedByNorm.has(newNorm)) {
        return allowedByNorm.get(newNorm)!;
      }
    }
    return null;
  });
}

/**
 * Resolve a single finding root through `mappings`, returning the authorized
 * current project root or `null` if neither the original nor mapped root is in
 * `projectRoots` (OT-18.21).
 */
export function resolveAuthorizedFindingRoot(
  findingRoot: string,
  projectRoots: readonly string[],
  mappings: readonly RepoMoveMapping[],
): string | null {
  return resolveAuthorizedTraceRoots([findingRoot], projectRoots, mappings)[0] ?? null;
}

export function relocateEvidenceLinks(
  scan: ReportScanInput,
  mappings: readonly RepoMoveMapping[],
): RelocatedEvidenceLink[] {
  const dupLinks = detectDuplicateLinks(scan);
  const scannedRoots = scan.scan.scanned_roots ?? [];
  const vcsList = scan.scan.vcs_provenance ?? [];

  const vcsForRoot = (root: string) => {
    const target = normDir(root);
    const idx = scannedRoots.findIndex((r) => normDir(r) === target);
    if (idx >= 0 && vcsList[idx]) return vcsList[idx];
    if (vcsList.length === 1) return vcsList[0];
    return undefined;
  };

  const mapRoot = (root: string): string => {
    const target = normDir(root);
    const hit = mappings.find((m) => normDir(m.old_root) === target);
    return hit ? hit.new_root : root;
  };

  return scan.findings.map((finding) => {
    const trace = traceRefForFinding(scan, finding, dupLinks);
    const rootVcs = vcsForRoot(finding.root);
    const commit = rootVcs?.revision_id ?? null;
    const matched = mappings.find((m) => normDir(m.old_root) === normDir(finding.root));
    const relocatedRoot = matched?.new_root ?? finding.root;
    const relocatedRepoUri = matched?.new_repo_uri ?? rootVcs?.repository_uri ?? null;
    const rel = finding.path.replace(/^\.\//, '');
    const safeRel = rel.length > 0 && !rel.startsWith('/') && !rel.split('/').includes('..');

    let permalink: string | null = null;
    if (relocatedRepoUri && commit && safeRel) {
      const base = relocatedRepoUri.replace(/\/+$/, '').replace(/\.git$/, '');
      const frag = finding.line ? `#L${finding.line}` : '';
      permalink = `${base}/blob/${commit}/${rel}${frag}`;
    }

    // Bind each reachability step to its OWN repository root (`root_index`)
    // rather than rebasing cross-root steps onto the finding's root (OT-18.21).
    const relocatedStepPaths = (finding.reachability?.steps ?? [])
      .map((s) => {
        const cleanPath = s.path?.replace(/^\.\//, '') ?? '';
        if (!cleanPath) return '';
        const stepOrigRoot =
          typeof s.root_index === 'number' && scannedRoots[s.root_index]
            ? scannedRoots[s.root_index]
            : finding.root;
        const stepRelocatedRoot = mapRoot(stepOrigRoot);
        return `${normDir(stepRelocatedRoot)}/${cleanPath}`;
      })
      .filter((p) => p.length > 0);

    return {
      trace,
      original_root: finding.root,
      relocated_root: relocatedRoot,
      relative_path: rel,
      line: finding.line ?? null,
      relocated_repo_uri: relocatedRepoUri,
      permalink,
      relocated_step_paths: relocatedStepPaths,
      valid: safeRel,
    };
  });
}

// ---------------------------------------------------------------------------
// OT-18.22: Strict threshold input validation (blank = disabled, invalid != null)
// ---------------------------------------------------------------------------

export type ParsedLimitResult =
  | { valid: true; value: number | null }
  | { valid: false; error: string };

/**
 * Validate a policy threshold text input, distinguishing intentionally blank
 * (disabled) fields from negative numbers, decimals, typos, or unsafe integers
 * so invalid inputs NEVER silently pass a policy check (OT-18.22).
 */
export function parsePolicyLimitInput(raw: string): ParsedLimitResult {
  const trimmed = raw.trim();
  if (trimmed === '') return { valid: true, value: null };
  if (!/^(0|[1-9][0-9]*)$/.test(trimmed)) {
    return { valid: false, error: 'Enter a whole number 0 or greater, or leave blank to disable.' };
  }
  const n = Number(trimmed);
  if (!Number.isSafeInteger(n) || n < 0) {
    return { valid: false, error: 'Enter a safe whole number 0 or greater.' };
  }
  return { valid: true, value: n };
}

// ---------------------------------------------------------------------------
// OT-18.22: Compare policy outcomes under a proposed threshold change
// ---------------------------------------------------------------------------

export interface PolicyThresholds {
  name: string;
  max_critical?: number | null;
  max_high?: number | null;
  max_medium?: number | null;
  max_open?: number | null;
}

export interface ThresholdCheckOutcome {
  metric: 'max_critical' | 'max_high' | 'max_medium' | 'max_open';
  actual: number;
  limit: number;
  passed: boolean;
}

export interface PolicyEvaluation {
  policy_name: string;
  passed: boolean;
  exit_code: 0 | 1;
  checks: ThresholdCheckOutcome[];
  counted_traces: ReportTraceRef[];
  excluded_traces: ReportTraceRef[];
}

export interface PolicyThresholdComparison {
  report_id: string;
  current: PolicyEvaluation;
  proposed: PolicyEvaluation;
  outcome_changed: boolean;
  transition: 'pass_to_fail' | 'fail_to_pass' | 'pass_unchanged' | 'fail_unchanged';
  newly_failing_metrics: ThresholdCheckOutcome['metric'][];
  newly_passing_metrics: ThresholdCheckOutcome['metric'][];
  decisive_traces: ReportTraceRef[];
}

function evaluatePolicy(
  scan: ReportScanInput,
  policy: PolicyThresholds,
  honorExceptions: boolean,
): PolicyEvaluation {
  const dupLinks = detectDuplicateLinks(scan);
  const counted: ReportTraceRef[] = [];
  const excluded: ReportTraceRef[] = [];
  let crit = 0;
  let high = 0;
  let med = 0;
  let open = 0;

  for (const finding of scan.findings) {
    const trace = traceRefForFinding(scan, finding, dupLinks);
    if (trace.disposition === 'duplicate' || trace.disposition === 'resolved') {
      excluded.push(trace);
      continue;
    }
    const suppressedByException =
      trace.disposition === 'accepted_risk' ||
      trace.disposition === 'deferred' ||
      trace.disposition === 'false_positive' ||
      trace.disposition === 'suppressed' ||
      isPolicySuppressed(finding);

    if (honorExceptions && suppressedByException) {
      excluded.push(trace);
      continue;
    }

    open += 1;
    if (finding.severity === 'critical') crit += 1;
    else if (finding.severity === 'high') high += 1;
    else if (finding.severity === 'medium') med += 1;
    counted.push(trace);
  }

  const checks: ThresholdCheckOutcome[] = [];
  if (policy.max_critical != null) {
    checks.push({ metric: 'max_critical', actual: crit, limit: policy.max_critical, passed: crit <= policy.max_critical });
  }
  if (policy.max_high != null) {
    checks.push({ metric: 'max_high', actual: high, limit: policy.max_high, passed: high <= policy.max_high });
  }
  if (policy.max_medium != null) {
    checks.push({ metric: 'max_medium', actual: med, limit: policy.max_medium, passed: med <= policy.max_medium });
  }
  if (policy.max_open != null) {
    checks.push({ metric: 'max_open', actual: open, limit: policy.max_open, passed: open <= policy.max_open });
  }

  const passed = checks.every((c) => c.passed);
  return {
    policy_name: policy.name,
    passed,
    exit_code: passed ? 0 : 1,
    checks,
    counted_traces: counted,
    excluded_traces: excluded,
  };
}

export function comparePolicyThresholds(
  scan: ReportScanInput,
  currentPolicy: PolicyThresholds,
  proposedPolicy: PolicyThresholds,
): PolicyThresholdComparison {
  const current = evaluatePolicy(scan, currentPolicy, true);
  const proposed = evaluatePolicy(scan, proposedPolicy, true);
  const outcomeChanged = current.passed !== proposed.passed;
  const transition: PolicyThresholdComparison['transition'] =
    current.passed && !proposed.passed
      ? 'pass_to_fail'
      : !current.passed && proposed.passed
        ? 'fail_to_pass'
        : current.passed
          ? 'pass_unchanged'
          : 'fail_unchanged';

  const curByMetric = new Map(current.checks.map((c) => [c.metric, c.passed]));
  const newlyFailing: ThresholdCheckOutcome['metric'][] = [];
  const newlyPassing: ThresholdCheckOutcome['metric'][] = [];
  for (const check of proposed.checks) {
    const prev = curByMetric.get(check.metric) ?? true;
    if (prev && !check.passed) newlyFailing.push(check.metric);
    else if (!prev && check.passed) newlyPassing.push(check.metric);
  }

  const failingSet = new Set(newlyFailing);
  const decisive = proposed.counted_traces.filter(
    (t) =>
      failingSet.has('max_open') ||
      (failingSet.has('max_critical') && t.severity === 'critical') ||
      (failingSet.has('max_high') && t.severity === 'high') ||
      (failingSet.has('max_medium') && t.severity === 'medium'),
  );

  return {
    report_id: scan.scan.id,
    current,
    proposed,
    outcome_changed: outcomeChanged,
    transition,
    newly_failing_metrics: newlyFailing,
    newly_passing_metrics: newlyPassing,
    decisive_traces: decisive,
  };
}

// ---------------------------------------------------------------------------
// OT-18.23: Show which exceptions changed the CI exit result
// ---------------------------------------------------------------------------

export interface DecisiveException {
  trace: ReportTraceRef;
  source_file: string;
  justification: string;
  author: string | null;
  expires_at: string | null;
  flipped_metrics: ThresholdCheckOutcome['metric'][];
}

export interface CiExceptionImpact {
  report_id: string;
  exit_code_without_exceptions: 0 | 1;
  exit_code_with_exceptions: 0 | 1;
  exit_result_changed: boolean;
  decisive_exceptions: DecisiveException[];
  summary: string;
}

export function identifyDecisiveExceptions(
  scan: ReportScanInput,
  policy: PolicyThresholds,
): CiExceptionImpact {
  const without = evaluatePolicy(scan, policy, false);
  const withEx = evaluatePolicy(scan, policy, true);
  const changed = without.exit_code !== withEx.exit_code;

  const flippedMetrics: ThresholdCheckOutcome['metric'][] = [];
  for (let i = 0; i < without.checks.length; i++) {
    const a = without.checks[i];
    const b = withEx.checks[i];
    if (a && b && !a.passed && b.passed) flippedMetrics.push(a.metric);
  }

  const excludedWith = new Set(withEx.excluded_traces.map((t) => t.finding_fingerprint));
  const countedWithout = new Set(without.counted_traces.map((t) => t.finding_fingerprint));
  const dupLinks = detectDuplicateLinks(scan);
  const decisive: DecisiveException[] = [];

  if (changed) {
    for (const finding of scan.findings) {
      const fp = finding.fingerprint;
      if (!excludedWith.has(fp) || !countedWithout.has(fp)) continue;
      const matching = flippedMetrics.filter(
        (m) =>
          m === 'max_open' ||
          (m === 'max_critical' && finding.severity === 'critical') ||
          (m === 'max_high' && finding.severity === 'high') ||
          (m === 'max_medium' && finding.severity === 'medium'),
      );
      if (matching.length === 0) continue;
      const sup = finding.suppressions?.[0];
      decisive.push({
        trace: traceRefForFinding(scan, finding, dupLinks),
        source_file: sup?.source_file ?? 'review_decision',
        justification:
          sup?.justification ?? scan.annotations.suppressions?.[fp] ?? 'Active exception',
        author: sup?.author ?? null,
        expires_at: sup?.expires_at ?? null,
        flipped_metrics: matching,
      });
    }
  }

  return {
    report_id: scan.scan.id,
    exit_code_without_exceptions: without.exit_code,
    exit_code_with_exceptions: withEx.exit_code,
    exit_result_changed: changed,
    decisive_exceptions: decisive,
    summary: changed
      ? `Hypothetical severity preview exit changed from ${without.exit_code} to ${withEx.exit_code} due to ${decisive.length} active exception record(s) (${flippedMetrics.join(', ')}).`
      : `Active exceptions didn’t change the hypothetical severity preview exit (remained ${withEx.exit_code}).`,
  };
}

// ---------------------------------------------------------------------------
// OT-18.23: Actual CI review-status evaluator parity (`security-review-status.mjs`)
// ---------------------------------------------------------------------------

export interface CiReviewPolicy {
  max_open?: number | null;
  max_in_progress?: number | null;
  max_unreviewed_growth?: number | null;
}

export interface SavedReviewCounts {
  total: number;
  open: number;
  in_progress: number;
  not_relevant: number;
  false_positives: number;
  skipped_engines: number;
  truncated: boolean;
}

export interface CiReviewPolicyCheck {
  rule: 'max_open' | 'max_in_progress' | 'max_unreviewed_growth';
  actual: number;
  limit: number;
  passed: boolean;
}

export interface CiReviewPolicyEvaluation {
  status: 'passed' | 'policy_failed' | 'incomplete' | 'reported';
  exit_code: 0 | 1 | 2;
  counts: SavedReviewCounts;
  checks: CiReviewPolicyCheck[];
}

export interface CiReviewExceptionImpact {
  report_id: string;
  mode: 'actual_ci_review_policy';
  with_exceptions: CiReviewPolicyEvaluation;
  without_exceptions: CiReviewPolicyEvaluation;
  exit_code_without_exceptions: 0 | 1 | 2;
  exit_code_with_exceptions: 0 | 1 | 2;
  exit_result_changed: boolean;
  decisive_exceptions: Array<{
    trace: ReportTraceRef;
    source_file: string;
    justification: string;
    author: string | null;
    expires_at: string | null;
    flipped_rules: Array<'max_open' | 'max_in_progress' | 'max_unreviewed_growth'>;
  }>;
  /** Number of findings with inline suppressions only (no saved review decision) that CI still counts as open. */
  unapplied_inline_suppressions: number;
  summary: string;
}

function isSavedReviewException(
  scan: ReportScanInput,
  fingerprint: string,
): boolean {
  const isInProgress = Boolean(scan.annotations.in_progress?.[fingerprint]);
  const isFp = (scan.annotations.false_positives ?? []).includes(fingerprint);
  const hasSuppressionNote = scan.annotations.suppressions?.[fingerprint] !== undefined;
  const outcome = scan.annotations.outcomes?.[fingerprint];
  if (isInProgress || isFp || !hasSuppressionNote) return false;
  return outcome !== 'confirmed' && outcome !== 'duplicate';
}

/**
 * Compute saved review counts matching Otto's `/review-status` SQL projection
 * (`crates/otto-security/src/triage/status.rs`) and
 * `ui/scripts/security-review-status.mjs` aggregate contract (OT-18.23).
 *
 * Strictly follows the daemon's saved review-status projection:
 * - `in_progress[fp]` -> `in_progress`
 * - else `annotations.suppressions[fp]` -> `not_relevant` (with `false_positives` subset)
 * - else -> `open`
 *
 * Inline `finding.suppressions[]` WITHOUT a saved review decision are counted
 * as `open` (identical to `triage/status.rs:75-96`), never suppressed.
 */
export function computeSavedReviewCounts(
  scan: ReportScanInput,
  honorExceptions = true,
): SavedReviewCounts {
  let open = 0;
  let in_progress = 0;
  let not_relevant = 0;
  let false_positives = 0;

  for (const finding of scan.findings) {
    const fp = finding.fingerprint;
    const isInProgress = Boolean(scan.annotations.in_progress?.[fp]);
    const isFp = (scan.annotations.false_positives ?? []).includes(fp);
    const hasSuppressionNote = scan.annotations.suppressions?.[fp] !== undefined;

    if (isInProgress) {
      in_progress += 1;
      continue;
    }

    if (hasSuppressionNote) {
      if (isFp) {
        not_relevant += 1;
        false_positives += 1;
      } else if (!honorExceptions && isSavedReviewException(scan, fp)) {
        open += 1;
      } else {
        not_relevant += 1;
      }
    } else {
      open += 1;
    }
  }

  return {
    total: scan.findings.length,
    open,
    in_progress,
    not_relevant,
    false_positives,
    skipped_engines: (scan.scan.skipped ?? []).length,
    truncated: Boolean(scan.truncated || scan.scan.truncated),
  };
}

/**
 * Evaluate a saved report against the exact CI policy rules supported by
 * `ui/scripts/security-review-status.mjs` (`max_open`, `max_in_progress`,
 * `max_unreviewed_growth`), returning exit code 2 on incomplete reports
 * (`truncated` or `skipped_engines > 0`), 1 on policy failure, and 0 on pass
 * (OT-18.23).
 */
export function evaluateCiReviewStatusPolicy(
  counts: SavedReviewCounts,
  policy: CiReviewPolicy,
  previousCounts?: Pick<SavedReviewCounts, 'open'> | null,
): CiReviewPolicyEvaluation {
  if (counts.truncated || counts.skipped_engines > 0) {
    return {
      status: 'incomplete',
      exit_code: 2,
      counts,
      checks: [],
    };
  }
  const checks: CiReviewPolicyCheck[] = [];
  if (policy.max_open != null) {
    checks.push({
      rule: 'max_open',
      actual: counts.open,
      limit: policy.max_open,
      passed: counts.open <= policy.max_open,
    });
  }
  if (policy.max_in_progress != null) {
    checks.push({
      rule: 'max_in_progress',
      actual: counts.in_progress,
      limit: policy.max_in_progress,
      passed: counts.in_progress <= policy.max_in_progress,
    });
  }
  if (policy.max_unreviewed_growth != null && previousCounts) {
    const growth = counts.open - previousCounts.open;
    checks.push({
      rule: 'max_unreviewed_growth',
      actual: growth,
      limit: policy.max_unreviewed_growth,
      passed: growth <= policy.max_unreviewed_growth,
    });
  }
  const failed = checks.some((c) => !c.passed);
  const status = checks.length === 0 ? 'reported' : failed ? 'policy_failed' : 'passed';
  return {
    status,
    exit_code: failed ? 1 : 0,
    counts,
    checks,
  };
}

/**
 * Audit which saved review exceptions changed the ACTUAL CI review-status exit
 * code (`max_open`, `max_in_progress`, `max_unreviewed_growth`), matching
 * `crates/otto-security/src/triage/status.rs` and
 * `ui/scripts/security-review-status.mjs` (OT-18.23).
 *
 * When `daemonCounts` (fetched from `/review-status`) is supplied, uses it as
 * the authoritative `with_exceptions` baseline. Inline-only suppressions
 * without saved review decisions do NOT reduce CI `open` counts.
 */
export function identifyCiReviewExceptionImpact(
  scan: ReportScanInput,
  policy: CiReviewPolicy,
  previousCounts?: Pick<SavedReviewCounts, 'open'> | null,
  daemonCounts?: SavedReviewCounts | null,
): CiReviewExceptionImpact {
  const localWith = computeSavedReviewCounts(scan, true);
  const localWithout = computeSavedReviewCounts(scan, false);
  const savedExceptionDelta = Math.max(0, localWithout.open - localWith.open);
  const countsWith: SavedReviewCounts = daemonCounts ? { ...daemonCounts } : localWith;
  const countsWithout: SavedReviewCounts = daemonCounts
    ? {
        ...daemonCounts,
        open: daemonCounts.open + savedExceptionDelta,
        not_relevant: Math.max(0, daemonCounts.not_relevant - savedExceptionDelta),
      }
    : localWithout;

  const withEx = evaluateCiReviewStatusPolicy(countsWith, policy, previousCounts);
  const withoutEx = evaluateCiReviewStatusPolicy(countsWithout, policy, previousCounts);
  const changed = withoutEx.exit_code !== withEx.exit_code;

  const flippedRules: Array<'max_open' | 'max_in_progress' | 'max_unreviewed_growth'> = [];
  for (let i = 0; i < withoutEx.checks.length; i++) {
    const a = withoutEx.checks[i];
    const b = withEx.checks[i];
    if (a && b && !a.passed && b.passed) flippedRules.push(a.rule);
  }

  let unappliedInline = 0;
  for (const finding of scan.findings) {
    const fp = finding.fingerprint;
    const hasSavedDecision =
      Boolean(scan.annotations.in_progress?.[fp]) ||
      scan.annotations.suppressions?.[fp] !== undefined;
    if (!hasSavedDecision && isPolicySuppressed(finding)) {
      unappliedInline += 1;
    }
  }

  const dupLinks = detectDuplicateLinks(scan);
  const decisive: CiReviewExceptionImpact['decisive_exceptions'] = [];
  if (changed && flippedRules.length > 0) {
    for (const finding of scan.findings) {
      const fp = finding.fingerprint;
      if (!isSavedReviewException(scan, fp)) continue;
      const sup = finding.suppressions?.[0];
      decisive.push({
        trace: traceRefForFinding(scan, finding, dupLinks),
        source_file: sup?.source_file ?? 'review_decision',
        justification:
          scan.annotations.suppressions?.[fp] ?? sup?.justification ?? 'Saved review exception',
        author: sup?.author ?? null,
        expires_at: sup?.expires_at ?? null,
        flipped_rules: flippedRules,
      });
    }
  }

  const inlineNote =
    unappliedInline > 0
      ? ` ${unappliedInline} inline-only suppression(s) without saved review decisions remain open in /review-status.`
      : '';

  const summary =
    withEx.status === 'incomplete'
      ? `Actual CI check exits 2 (incomplete: ${countsWith.truncated ? 'truncated' : `${countsWith.skipped_engines} skipped engine(s)`}); exceptions don’t override incomplete status.`
      : changed
        ? `Actual CI review-status exit changed from ${withoutEx.exit_code} to ${withEx.exit_code} due to ${decisive.length} saved review exception(s) (${flippedRules.join(', ')}).${inlineNote}`
        : `Saved review exceptions didn’t change the actual CI review-status exit code (remained ${withEx.exit_code}).${inlineNote}`;

  return {
    report_id: scan.scan.id,
    mode: 'actual_ci_review_policy',
    with_exceptions: withEx,
    without_exceptions: withoutEx,
    exit_code_without_exceptions: withoutEx.exit_code,
    exit_code_with_exceptions: withEx.exit_code,
    exit_result_changed: changed,
    decisive_exceptions: decisive,
    unapplied_inline_suppressions: unappliedInline,
    summary,
  };
}
