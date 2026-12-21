// Recent equivalent-run failure comparison & rerun advisory (OT-25.02).
// Pure domain module (no Svelte runes, no DOM, no stores).

import type {
  FailureClassification,
  RecommendedAction,
  HistoryScope,
  EquivalentOutcomeKind,
  EquivalentRunOutcome,
  FailureHistoryComparison,
  ScopedFollowUp,
  RunRerunAdvisory,
} from '../../../lib/api/types/ci-analysis';
import type { JenkinsBuildFacts } from '../../../lib/api/types';
import type { BadgeTone } from '../../../lib/status';
import {
  isFailureConclusion,
  jenkinsStageConclusion,
  normalizeFailureSignature,
  type FailureIsolation,
} from './isolation.ts';

export type {
  FailureClassification,
  RecommendedAction,
  HistoryScope,
  EquivalentOutcomeKind,
  EquivalentRunOutcome,
  FailureHistoryComparison,
  ScopedFollowUp,
  RunRerunAdvisory,
};

export interface FailureTargetInput {
  target_key: string;
  target_name: string;
  variant_key: string;
  signature: string;
  failed_step?: string;
  current_commit_sha?: string;
  current_branch?: string;
}

export interface HistorySampleInput {
  run_id: string;
  run_number: number;
  commit_sha?: string;
  branch?: string;
  timestamp?: string;
  conclusion?: string;
  failure_signature?: string;
}

export function classificationMeta(c: FailureClassification): { label: string; tone: BadgeTone } {
  switch (c) {
    case 'repeated_deterministic': return { label: 'Repeated deterministic', tone: 'bad' };
    case 'new_regression': return { label: 'New regression', tone: 'bad' };
    case 'intermittent_flake': return { label: 'Intermittent flake', tone: 'warn' };
    case 'insufficient_history': return { label: 'Insufficient history', tone: 'neutral' };
  }
}

export function classifyFailureAgainstHistory(
  target: FailureTargetInput,
  samples: readonly HistorySampleInput[],
): FailureHistoryComparison {
  const outcomes: EquivalentRunOutcome[] = [];
  let excludedRuns = 0;
  let passCount = 0;
  let sameFailureCount = 0;
  let otherFailureCount = 0;
  let sameCommitSameFail = 0;
  let sameCommitPass = 0;
  let sameBranchMatches = 0;
  let lastGreenCommit: string | undefined;
  let lastGreenRunNumber: number | undefined;

  for (const s of samples) {
    const sameCommit = !!target.current_commit_sha && s.commit_sha === target.current_commit_sha;
    const sameBranch = !!target.current_branch && s.branch === target.current_branch;
    if (sameBranch) sameBranchMatches++;
    const conc = s.conclusion?.toLowerCase();
    let outcome: EquivalentOutcomeKind = 'skipped';
    let sigMatch = false;

    if (conc === 'success') {
      passCount++;
      if (sameCommit) sameCommitPass++;
      if (lastGreenRunNumber === undefined) {
        lastGreenRunNumber = s.run_number;
        lastGreenCommit = s.commit_sha;
      }
      outcome = 'pass';
    } else if (isFailureConclusion(conc)) {
      if (s.failure_signature && s.failure_signature === target.signature) {
        sameFailureCount++;
        if (sameCommit) sameCommitSameFail++;
        outcome = 'same_failure';
        sigMatch = true;
      } else {
        otherFailureCount++;
        outcome = 'other_failure';
      }
    } else {
      excludedRuns++;
    }

    outcomes.push({
      run_id: s.run_id,
      run_number: s.run_number,
      commit_sha: s.commit_sha,
      branch: s.branch,
      timestamp: s.timestamp,
      outcome,
      signature_matched: sigMatch,
    });
  }

  const comparable = outcomes.filter((o) => o.outcome !== 'skipped');
  const comparedRuns = comparable.length;
  const scope: HistoryScope =
    sameCommitSameFail + sameCommitPass > 0
      ? 'same_commit'
      : sameBranchMatches > 0
        ? 'same_branch'
        : 'default_branch_baseline';

  let priorConsecutiveSame = 0;
  for (const o of comparable) {
    if (o.outcome === 'same_failure') priorConsecutiveSame++;
    else break;
  }
  const consecutiveSame = priorConsecutiveSame + 1;

  let priorConsecutivePasses = 0;
  for (const o of comparable) {
    if (o.outcome === 'pass') priorConsecutivePasses++;
    else break;
  }

  let hasAlternation = false;
  for (let i = 0; i + 1 < comparable.length; i++) {
    const a = comparable[i].outcome;
    const b = comparable[i + 1].outcome;
    if ((a === 'pass' && b === 'same_failure') || (a === 'same_failure' && b === 'pass')) {
      hasAlternation = true;
      break;
    }
  }

  let classification: FailureClassification;
  if (sameCommitPass > 0) {
    classification = 'intermittent_flake';
  } else if (sameCommitSameFail >= 1) {
    classification = 'repeated_deterministic';
  } else if (priorConsecutiveSame >= 1 && !hasAlternation) {
    classification = 'repeated_deterministic';
  } else if (sameFailureCount >= 1 && passCount >= 1) {
    classification = 'intermittent_flake';
  } else if (
    sameFailureCount === 0 &&
    priorConsecutivePasses >= 1 &&
    (comparedRuns >= 2 || (!!lastGreenCommit && lastGreenCommit !== target.current_commit_sha))
  ) {
    classification = 'new_regression';
  } else if (comparedRuns < 2) {
    classification = 'insufficient_history';
  } else if (priorConsecutiveSame >= 1) {
    classification = 'repeated_deterministic';
  } else {
    classification = 'new_regression';
  }

  let recommendedAction: RecommendedAction;
  let suggestRerun = false;
  let suppressBlindRerun = false;
  let rationale = '';
  let followUp = '';

  if (classification === 'repeated_deterministic') {
    recommendedAction = 'investigate_fix';
    suppressBlindRerun = true;
    rationale =
      sameCommitSameFail >= 1
        ? `Repeated deterministically ${sameCommitSameFail + 1} times on commit ${(target.current_commit_sha ?? 'current').slice(0, 8)} with the same failure signature.`
        : `Repeated deterministically across ${consecutiveSame} consecutive equivalent runs with 0 intermittent passes.`;
    followUp = `Do not rerun ${target.target_name} — open a read-only investigation and fix the root cause.`;
  } else if (classification === 'intermittent_flake') {
    recommendedAction = 'scoped_rerun';
    suggestRerun = true;
    rationale = `Intermittent flake: matched this signature in ${sameFailureCount + 1} of ${comparedRuns + 1} equivalent runs (${passCount} passed).`;
    followUp = `Rerun only ${target.target_name} (scoped retry) and track the flake separately.`;
  } else if (classification === 'new_regression') {
    recommendedAction = 'investigate_regression';
    suppressBlindRerun = true;
    const ref = lastGreenCommit ? ` since ${lastGreenCommit.slice(0, 8)}` : '';
    rationale = `New deterministic regression${ref}: ${priorConsecutivePasses} consecutive prior equivalent ${priorConsecutivePasses === 1 ? 'run' : 'runs'} passed with 0 matching failures.`;
    followUp = `Investigate ${target.target_name} at the current commit before rerunning.`;
  } else {
    recommendedAction = 'inspect_logs';
    rationale = `Insufficient history: only ${comparedRuns} comparable equivalent ${comparedRuns === 1 ? 'run' : 'runs'} available.`;
    followUp = `Inspect ${target.target_name} logs before deciding whether to rerun.`;
  }

  return {
    target_key: target.target_key,
    target_name: target.target_name,
    variant_key: target.variant_key,
    signature: target.signature,
    failed_step: target.failed_step,
    classification,
    recommended_action: recommendedAction,
    suggest_rerun: suggestRerun,
    suppress_blind_rerun: suppressBlindRerun,
    scope,
    compared_runs: comparedRuns,
    excluded_runs: excludedRuns,
    pass_count: passCount,
    same_failure_count: sameFailureCount,
    other_failure_count: otherFailureCount,
    consecutive_same_failures: consecutiveSame,
    prior_consecutive_passes: priorConsecutivePasses,
    last_green_commit: lastGreenCommit,
    last_green_run_number: lastGreenRunNumber,
    recent_outcomes: outcomes,
    rationale,
    follow_up: followUp,
  };
}

export function buildRunRerunAdvisory(comparisons: readonly FailureHistoryComparison[]): RunRerunAdvisory {
  if (comparisons.length === 0) {
    return {
      overall_suggest_rerun: false,
      suppress_blind_rerun: false,
      overall_classification: 'insufficient_history',
      comparisons: [],
      scoped_follow_ups: [],
    };
  }
  const hasRepeated = comparisons.some((c) => c.classification === 'repeated_deterministic');
  const hasRegression = comparisons.some((c) => c.classification === 'new_regression');
  const hasFlake = comparisons.some((c) => c.classification === 'intermittent_flake');
  const allFlakes = comparisons.every((c) => c.classification === 'intermittent_flake');

  const overallClassification: FailureClassification = hasRepeated
    ? 'repeated_deterministic'
    : hasRegression
      ? 'new_regression'
      : hasFlake
        ? 'intermittent_flake'
        : 'insufficient_history';

  let suppressReason: string | undefined;
  if (hasRepeated && hasFlake) {
    suppressReason = 'Blind rerun suppressed: deterministic repeated failure mixed with an intermittent flake. Fix the deterministic failure first, then run a scoped retry for the flake.';
  } else if (hasRegression && hasFlake) {
    suppressReason = 'Blind rerun suppressed: new regression mixed with an intermittent flake. Investigate the new regression first and handle the flaky job with a scoped retry.';
  } else if (hasRepeated) {
    suppressReason = 'Blind rerun suppressed: the exact same failure signature already repeated deterministically.';
  } else if (hasRegression) {
    suppressReason = 'Blind rerun suppressed: this is a new failure following passing equivalent runs — investigate the change first.';
  }

  const rank: Record<FailureClassification, number> = {
    repeated_deterministic: 0,
    new_regression: 1,
    insufficient_history: 2,
    intermittent_flake: 3,
  };
  const ordered = [...comparisons].sort((a, b) => rank[a.classification] - rank[b.classification]);
  const scopedFollowUps: ScopedFollowUp[] = ordered.map((c) => ({
    target_key: c.target_key,
    target_name: c.target_name,
    classification: c.classification,
    action: c.recommended_action,
    label:
      c.recommended_action === 'investigate_fix'
        ? `Fix ${c.target_name}`
        : c.recommended_action === 'investigate_regression'
          ? `Investigate ${c.target_name}`
          : c.recommended_action === 'scoped_rerun'
            ? `Scoped rerun: ${c.target_name}`
            : `Inspect ${c.target_name}`,
    detail: c.follow_up,
  }));

  return {
    overall_suggest_rerun: allFlakes,
    suppress_blind_rerun: hasRepeated || hasRegression,
    suppress_reason: suppressReason,
    overall_classification: overallClassification,
    comparisons: [...comparisons],
    scoped_follow_ups: scopedFollowUps,
  };
}

export function compareJenkinsFailuresAgainstHistory(
  currentNumber: number,
  currentCommit: string | undefined,
  currentBranch: string | undefined,
  isolation: FailureIsolation,
  recentFacts: readonly JenkinsBuildFacts[],
): RunRerunAdvisory {
  const actionable = [...isolation.origins, ...isolation.independent_failures];
  if (actionable.length === 0) return buildRunRerunAdvisory([]);

  const comparisons = actionable.map((group) => {
    const samples: HistorySampleInput[] = recentFacts
      .filter((b) => b.number !== currentNumber && !b.building)
      .slice(0, 12)
      .map((b) => {
        const tick = b.stages?.find(
          (t) =>
            t.name.toLowerCase() === group.node_name.toLowerCase() ||
            (group.failed_step && t.name.toLowerCase() === group.failed_step.toLowerCase()),
        );
        // Never assign the whole-build conclusion to a missing or unrun stage (OT-25.02).
        const conc = tick ? jenkinsStageConclusion(tick.status) : undefined;
        const sig = isFailureConclusion(conc)
          ? normalizeFailureSignature(tick?.name ?? group.failed_step ?? group.node_name, undefined)
          : undefined;
        return {
          run_id: String(b.number),
          run_number: b.number,
          commit_sha: b.commit,
          branch: b.branch,
          timestamp: String(b.timestamp),
          conclusion: conc,
          failure_signature: sig,
        };
      });
    return classifyFailureAgainstHistory(
      {
        target_key: group.group_id,
        target_name: group.node_name,
        variant_key: group.node_key,
        signature: group.signature,
        failed_step: group.failed_step,
        current_commit_sha: currentCommit,
        current_branch: currentBranch,
      },
      samples,
    );
  });
  return buildRunRerunAdvisory(comparisons);
}

/** Guidance text for rerun/rebuild confirmation dialogs (OT-25.02). */
export function evaluateRerunGuard(advisory?: RunRerunAdvisory | null): {
  suppressed: boolean;
  warning?: string;
} {
  if (!advisory || !advisory.suppress_blind_rerun) return { suppressed: false };
  return {
    suppressed: true,
    warning: advisory.suppress_reason ?? 'History indicates a deterministic failure — investigate before rerunning.',
  };
}
