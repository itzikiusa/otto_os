import type { EvalIteration, EvalScore } from '../../lib/api/types';

// ---------------------------------------------------------------------------
// OT-33.09: Distinguish infrastructure failures from quality failures
// ---------------------------------------------------------------------------

export interface FailureClassification {
  input_id: string;
  revision_id: string;
  failure_class: 'infrastructure' | 'quality' | 'none';
  category: string;
  retryable: boolean;
  counts_as_quality_regression: boolean;
  evidence: string;
}

const INFRA_PATTERNS: [string, string[]][] = [
  ['rate_limit', ['429', 'rate limit', 'too many requests', 'quota exceeded']],
  ['timeout', ['timed out', 'timeout', 'deadline exceeded', 'etimedout']],
  ['network', ['connection refused', 'dns', 'econnreset', 'network', '502 bad gateway', '503 service', 'tls']],
  ['oom_crash', ['out of memory', 'sigkill', 'killed (137)', 'oom', 'panic']],
  ['worktree_error', ['git worktree', 'cannot lock ref', 'no space left', 'spawn', 'binary not found', 'enoent']],
  ['cancelled', ['cancelled', 'canceled', 'aborted by user']],
];

export function classifyEvalFailure(
  inputId: string,
  revisionId: string,
  status: string,
  errorNote: string,
  score?: EvalScore | null,
): FailureClassification {
  const lowerStatus = (status ?? '').trim().toLowerCase();
  const lowerNote = (errorNote ?? '').toLowerCase();

  for (const [cat, needles] of INFRA_PATTERNS) {
    if (needles.some((n) => lowerNote.includes(n))) {
      return {
        input_id: inputId,
        revision_id: revisionId,
        failure_class: 'infrastructure',
        category: cat,
        retryable: cat !== 'cancelled',
        counts_as_quality_regression: false,
        evidence: errorNote.trim(),
      };
    }
  }
  if (lowerStatus === 'cancelled') {
    return {
      input_id: inputId,
      revision_id: revisionId,
      failure_class: 'infrastructure',
      category: 'cancelled',
      retryable: false,
      counts_as_quality_regression: false,
      evidence: errorNote.trim() || 'Evaluation run was stopped.',
    };
  }
  if (score) {
    // Check command execution outcomes (timeouts / cancellations / spawn errors)
    // BEFORE classifying a failed test or lint command as a quality regression (OT-33.09).
    const signalDetails: [boolean, string][] = [
      [score.tests.ran && score.tests.score < 100, score.tests.detail ?? ''],
      [score.lint.ran && score.lint.score < 100, score.lint.detail ?? ''],
      [score.review.ran && score.proof_status === 'failed', score.review.detail ?? ''],
    ];
    for (const [failed, detail] of signalDetails) {
      if (!failed || !detail.trim()) continue;
      const lowerDetail = detail.toLowerCase();
      for (const [cat, needles] of INFRA_PATTERNS) {
        if (needles.some((n) => lowerDetail.includes(n))) {
          return {
            input_id: inputId,
            revision_id: revisionId,
            failure_class: 'infrastructure',
            category: cat,
            retryable: cat !== 'cancelled',
            counts_as_quality_regression: false,
            evidence: detail.trim(),
          };
        }
      }
    }
    if (score.tests.ran && score.tests.score < 100) {
      return {
        input_id: inputId,
        revision_id: revisionId,
        failure_class: 'quality',
        category: 'test_failure',
        retryable: false,
        counts_as_quality_regression: true,
        evidence: score.tests.detail,
      };
    }
    if (score.lint.ran && score.lint.score < 100) {
      return {
        input_id: inputId,
        revision_id: revisionId,
        failure_class: 'quality',
        category: 'lint_failure',
        retryable: false,
        counts_as_quality_regression: true,
        evidence: score.lint.detail,
      };
    }
    if (score.proof_status === 'failed' || (score.review.ran && score.review.score < 60)) {
      return {
        input_id: inputId,
        revision_id: revisionId,
        failure_class: 'quality',
        category: 'review_failure',
        retryable: false,
        counts_as_quality_regression: true,
        evidence: score.review.detail || `proof=${score.proof_status}, composite=${score.composite.toFixed(1)}`,
      };
    }
  }
  if (lowerStatus === 'error' || lowerStatus === 'failed') {
    return {
      input_id: inputId,
      revision_id: revisionId,
      failure_class: 'infrastructure',
      category: 'runtime_error',
      retryable: true,
      counts_as_quality_regression: false,
      evidence: errorNote.trim(),
    };
  }
  return {
    input_id: inputId,
    revision_id: revisionId,
    failure_class: 'none',
    category: 'passed',
    retryable: false,
    counts_as_quality_regression: false,
    evidence: '',
  };
}

// ---------------------------------------------------------------------------
// OT-33.10: Capture minimal failing inputs from evaluation sessions
// ---------------------------------------------------------------------------

export interface MinimalFailingInput {
  input_id: string;
  revision_id: string;
  skill_name: string;
  minimal_prompt: string;
  failing_check: string;
  repro_command: string;
  failing_locations: string[];
  failure_class: 'infrastructure' | 'quality' | 'none';
  original_prompt_chars: number;
  minimal_prompt_chars: number;
}

export function captureMinimalFailingInput(
  inputId: string,
  revisionId: string,
  skillName: string,
  fullPrompt: string,
  reproCommand: string,
  iter: Pick<EvalIteration, 'status' | 'note' | 'agents' | 'scoring'>,
): MinimalFailingInput | null {
  const cls = classifyEvalFailure(inputId, revisionId, iter.status, iter.note ?? '', iter.scoring);
  const failingLocations: string[] = [];
  let primaryFailure = '';
  for (const agent of iter.agents ?? []) {
    for (const f of agent.findings ?? []) {
      const sev = (f.severity ?? '').toLowerCase();
      if (sev === 'fail' || sev === 'error' || sev === 'critical') {
        if (!primaryFailure) primaryFailure = f.issue.trim();
        const loc = f.location?.trim();
        if (loc && !failingLocations.includes(loc)) failingLocations.push(loc);
      }
    }
  }
  if (!primaryFailure && cls.failure_class !== 'none') primaryFailure = cls.evidence;
  if (!primaryFailure) return null;

  const failureTokens = new Set(
    primaryFailure
      .toLowerCase()
      .split(/[^a-z0-9_/-]+/)
      .filter((t) => t.length >= 3),
  );
  const carriesInputSignal = (line: string): boolean => {
    const low = line.toLowerCase();
    const hasDigit = /\d/.test(line);
    const hasMarker =
      low.includes('input') ||
      low.includes('error') ||
      low.includes('fail') ||
      low.includes('http') ||
      low.includes('retry') ||
      low.includes('status') ||
      low.includes('expected') ||
      low.includes('actual') ||
      line.includes('=') ||
      line.includes('`') ||
      line.includes('"');
    const overlapsFailure =
      failureTokens.size > 0 &&
      low.split(/[^a-z0-9_/-]+/).some((w) => failureTokens.has(w));
    const overlapsLoc = failingLocations.some((loc) => loc && line.includes(loc));
    return hasDigit || hasMarker || overlapsFailure || overlapsLoc;
  };

  const nonEmpty = fullPrompt
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);

  // Retain failing inputs even under `Context:` or beyond 280 characters; only
  // strip pure boilerplate filler (`context:`, `background:`, `note:`, `fyi`)
  // when it carries zero input or failure signals, and validate that every
  // signal-bearing line survives.
  const kept: string[] = [];
  for (const trimmed of nonEmpty) {
    const lower = trimmed.toLowerCase();
    const isFiller =
      lower.startsWith('context:') ||
      lower.startsWith('background:') ||
      lower.startsWith('note:') ||
      lower.startsWith('fyi');
    if (isFiller && !carriesInputSignal(trimmed)) continue;
    kept.push(trimmed);
  }
  const candidate = kept.length > 0 ? kept.join('\n') : fullPrompt.trim();
  const droppedCritical = nonEmpty.some((l) => carriesInputSignal(l) && !candidate.includes(l));
  const minimalPrompt = droppedCritical ? fullPrompt.trim() : candidate;
  return {
    input_id: inputId,
    revision_id: revisionId,
    skill_name: skillName,
    minimal_prompt: minimalPrompt,
    failing_check: primaryFailure,
    repro_command: reproCommand.trim(),
    failing_locations: failingLocations,
    failure_class: cls.failure_class,
    original_prompt_chars: fullPrompt.length,
    minimal_prompt_chars: minimalPrompt.length,
  };
}
