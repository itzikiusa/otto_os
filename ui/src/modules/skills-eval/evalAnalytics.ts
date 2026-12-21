// Pure Skills Evaluator rigor, reproducibility, and diagnostic analytics
// (OT-33.04 .. OT-33.11, OT-33.22 .. OT-33.25).
// Zero browser/DOM dependencies so both Svelte components and Node unit tests
// import the exact same implementation. Mirrors `crates/otto-server/src/eval_score.rs`.

import type { EvalIteration, SkillEval } from '../../lib/api/types';
export * from './evalRepro.ts';

/** Opaque, full-identity input ID for an eval run (NEVER truncates prompt text
 *  and NEVER leaks private prompt content). For mutable golden tasks, binds the
 *  actual prompt fingerprint while preserving the golden task ID as a label
 *  prefix so different prompts under one golden_task_id never collide (OT-33.05). */
export function opaqueInputIdForEval(e: Pick<SkillEval, 'id' | 'golden_task_id' | 'task' | 'config'>): string {
  const cfg = (e.config ?? {}) as Record<string, unknown>;
  const gid = e.golden_task_id?.trim() ?? '';
  const trimmedTask = (e.task ?? '').trim();
  if (gid) {
    if (cfg.private === true) return `${gid}@private-${e.id}`;
    if (trimmedTask) return `${gid}@${deterministicFingerprint(trimmedTask).slice(0, 12)}`;
    return gid;
  }
  if (typeof cfg.input_id === 'string' && cfg.input_id.trim()) return cfg.input_id.trim();
  if (cfg.private === true) return `eval-${e.id}`;
  return trimmedTask ? `task-${deterministicFingerprint(trimmedTask).slice(0, 16)}` : `eval-${e.id}`;
}

/** Immutable tested-body revision identity for an eval iteration (distinguishes
 *  different skill bodies tested under the same skill name). */
export function bodyRevisionIdForIteration(
  e: Pick<SkillEval, 'id' | 'source_skill'>,
  it: Pick<EvalIteration, 'iter' | 'skill_before'>,
): string {
  const body = (it.skill_before ?? '').trim();
  if (body) return `${e.source_skill}@${deterministicFingerprint(body).slice(0, 10)}`;
  return `${e.source_skill}#${e.id.slice(0, 8)}#i${it.iter}`;
}

/** Deterministic 128-bit hex digest (pure JS, synchronous, browser + Node safe). */
export function deterministicFingerprint(input: string): string {
  let h1 = 0xdeadbeef ^ input.length;
  let h2 = 0x41c6ce57 ^ input.length;
  let h3 = 0x9e3779b9 ^ input.length;
  let h4 = 0x85ebca6b ^ input.length;
  for (let i = 0; i < input.length; i++) {
    const ch = input.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 2654435761);
    h2 = Math.imul(h2 ^ ch, 1597334677);
    h3 = Math.imul(h3 ^ (ch + i), 2246822519);
    h4 = Math.imul(h4 ^ (ch ^ (i << 3)), 3266489917);
  }
  const f = (x: number): string => {
    let v = Math.imul(x ^ (x >>> 16), 2246822507);
    v = Math.imul(v ^ (v >>> 13), 3266489909);
    return ((v ^ (v >>> 16)) >>> 0).toString(16).padStart(8, '0');
  };
  return `${f(h1)}${f(h2)}${f(h3)}${f(h4)}`;
}

function canonicalizePrompt(prompt: string): string {
  return prompt
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, ' ')
    .trim();
}

function tokenNgrams(canonical: string, n: number): Set<string> {
  const words = canonical.split(/\s+/).filter(Boolean);
  const out = new Set<string>();
  if (words.length === 0) return out;
  if (words.length <= n) {
    out.add(words.join(' '));
    return out;
  }
  for (let i = 0; i <= words.length - n; i++) {
    out.add(words.slice(i, i + n).join(' '));
  }
  return out;
}

// ---------------------------------------------------------------------------
// OT-33.04: Detect duplicate tasks across training and evaluation sets
// ---------------------------------------------------------------------------

export interface EvalTaskSample {
  id: string;
  run_id?: string;
  revision_id: string;
  prompt: string;
  tags?: string[];
}

export interface DuplicateTaskMatch {
  training_id: string;
  training_run_id?: string;
  training_revision: string;
  eval_id: string;
  eval_run_id?: string;
  eval_revision: string;
  match_kind: 'exact' | 'near_duplicate';
  similarity: number;
  canonical_fingerprint: string;
  shared_excerpt: string;
}

export interface DuplicateTaskReport {
  total_training: number;
  total_eval: number;
  duplicate_count: number;
  contamination_detected: boolean;
  matches: DuplicateTaskMatch[];
}

export function detectTrainEvalDuplicates(
  training: EvalTaskSample[],
  evaluation: EvalTaskSample[],
  similarityThreshold = 0.75,
): DuplicateTaskReport {
  const threshold = Math.max(0.1, Math.min(1, similarityThreshold));
  const matches: DuplicateTaskMatch[] = [];
  const seen = new Set<string>();
  for (const tr of training) {
    const trCanon = canonicalizePrompt(tr.prompt);
    const trFp = deterministicFingerprint(trCanon);
    const trGrams = tokenNgrams(trCanon, 3);
    for (const ev of evaluation) {
      const evCanon = canonicalizePrompt(ev.prompt);
      const evFp = deterministicFingerprint(evCanon);
      let matchKind: 'exact' | 'near_duplicate';
      let similarity: number;
      if (trCanon.length > 0 && trFp === evFp) {
        matchKind = 'exact';
        similarity = 1;
      } else {
        const evGrams = tokenNgrams(evCanon, 3);
        let inter = 0;
        for (const g of trGrams) if (evGrams.has(g)) inter++;
        const union = trGrams.size + evGrams.size - inter;
        const j = union === 0 ? 0 : inter / union;
        if (j < threshold) continue;
        matchKind = 'near_duplicate';
        similarity = j;
      }
      const dedupKey = `${tr.run_id ?? tr.id}\u0000${tr.revision_id}\u0000${ev.run_id ?? ev.id}\u0000${ev.revision_id}`;
      if (seen.has(dedupKey)) continue;
      seen.add(dedupKey);
      matches.push({
        training_id: tr.id,
        ...(tr.run_id ? { training_run_id: tr.run_id } : {}),
        training_revision: tr.revision_id,
        eval_id: ev.id,
        ...(ev.run_id ? { eval_run_id: ev.run_id } : {}),
        eval_revision: ev.revision_id,
        match_kind: matchKind,
        similarity,
        canonical_fingerprint: evFp,
        shared_excerpt: ev.prompt.slice(0, 120),
      });
    }
  }
  return {
    total_training: training.length,
    total_eval: evaluation.length,
    duplicate_count: matches.length,
    contamination_detected: matches.length > 0,
    matches,
  };
}

// ---------------------------------------------------------------------------
// OT-33.05: Show score ranges over repeated runs with identical inputs
// ---------------------------------------------------------------------------

export interface RepeatedRunSample {
  input_id: string;
  revision_id: string;
  run_id: string;
  score: number;
}

export interface ScoreRangeSummary {
  input_id: string;
  revision_id: string;
  run_ids: string[];
  sample_count: number;
  scores: number[];
  min: number;
  q1: number;
  median: number;
  mean: number;
  q3: number;
  max: number;
  range: number;
  std_dev: number;
}

function percentileSorted(sorted: number[], p: number): number {
  if (sorted.length === 0) return 0;
  if (sorted.length === 1) return sorted[0];
  const idx = Math.max(0, Math.min(1, p)) * (sorted.length - 1);
  const lo = Math.floor(idx);
  const hi = Math.ceil(idx);
  const frac = idx - lo;
  return sorted[lo] + (sorted[hi] - sorted[lo]) * frac;
}

export function computeRepeatedScoreRanges(samples: RepeatedRunSample[]): ScoreRangeSummary[] {
  const grouped = new Map<string, { input_id: string; revision_id: string; entries: { run_id: string; score: number }[] }>();
  for (const s of samples) {
    const key = `${s.input_id}\u0000${s.revision_id}`;
    const clamped = Number.isFinite(s.score) ? Math.max(0, Math.min(100, s.score)) : 0;
    let bucket = grouped.get(key);
    if (!bucket) {
      bucket = { input_id: s.input_id, revision_id: s.revision_id, entries: [] };
      grouped.set(key, bucket);
    }
    bucket.entries.push({ run_id: s.run_id, score: clamped });
  }
  const out: ScoreRangeSummary[] = [];
  for (const b of grouped.values()) {
    const runIds = b.entries.map((e) => e.run_id);
    const sorted = b.entries.map((e) => e.score).sort((a, c) => a - c);
    const n = sorted.length;
    const mean = sorted.reduce((acc, v) => acc + v, 0) / Math.max(1, n);
    const variance = n >= 2 ? sorted.reduce((acc, v) => acc + (v - mean) ** 2, 0) / (n - 1) : 0;
    const min = sorted[0];
    const max = sorted[n - 1];
    out.push({
      input_id: b.input_id,
      revision_id: b.revision_id,
      run_ids: runIds,
      sample_count: n,
      scores: sorted,
      min,
      q1: percentileSorted(sorted, 0.25),
      median: percentileSorted(sorted, 0.5),
      mean,
      q3: percentileSorted(sorted, 0.75),
      max,
      range: max - min,
      std_dev: Math.sqrt(variance),
    });
  }
  return out.sort((a, b) => a.input_id.localeCompare(b.input_id) || a.revision_id.localeCompare(b.revision_id));
}

// ---------------------------------------------------------------------------
// OT-33.06: Compare improvement against extra token cost
// ---------------------------------------------------------------------------

export interface RevisionCostSample {
  input_id: string;
  revision_id: string;
  score: number;
  input_tokens: number;
  output_tokens: number;
  cost_usd?: number;
}

export interface TokenEfficiencyReport {
  input_id: string;
  baseline_revision: string;
  candidate_revision: string;
  baseline_score: number;
  candidate_score: number;
  score_delta: number;
  baseline_tokens: number;
  candidate_tokens: number;
  token_delta: number;
  cost_delta_usd: number;
  points_per_1k_extra_tokens: number | null;
  verdict: 'free_win' | 'worthwhile' | 'costly_gain' | 'regression' | 'neutral';
}

export function compareImprovementVsTokenCost(
  baseline: RevisionCostSample,
  candidate: RevisionCostSample,
): TokenEfficiencyReport {
  const scoreDelta = candidate.score - baseline.score;
  const baseTok = Math.max(0, baseline.input_tokens) + Math.max(0, baseline.output_tokens);
  const candTok = Math.max(0, candidate.input_tokens) + Math.max(0, candidate.output_tokens);
  const tokenDelta = candTok - baseTok;
  const costDeltaUsd = (candidate.cost_usd ?? 0) - (baseline.cost_usd ?? 0);
  const pointsPer1k = tokenDelta > 0 ? scoreDelta / (tokenDelta / 1000) : null;

  let verdict: TokenEfficiencyReport['verdict'];
  if (scoreDelta < -0.5) verdict = 'regression';
  else if (scoreDelta > 0.5 && tokenDelta <= 0) verdict = 'free_win';
  else if (scoreDelta > 0.5) verdict = pointsPer1k != null && pointsPer1k >= 2.0 ? 'worthwhile' : 'costly_gain';
  else verdict = 'neutral';

  return {
    input_id: candidate.input_id,
    baseline_revision: baseline.revision_id,
    candidate_revision: candidate.revision_id,
    baseline_score: baseline.score,
    candidate_score: candidate.score,
    score_delta: scoreDelta,
    baseline_tokens: baseTok,
    candidate_tokens: candTok,
    token_delta: tokenDelta,
    cost_delta_usd: costDeltaUsd,
    points_per_1k_extra_tokens: pointsPer1k,
    verdict,
  };
}

// ---------------------------------------------------------------------------
// OT-33.07: Pin the model and tool versions used by a benchmark
// ---------------------------------------------------------------------------

export interface BenchmarkPin {
  benchmark_id: string;
  input_id: string;
  revision_id: string;
  provider: string;
  model: string;
  cli_version: string;
  tool_versions: Record<string, string>;
  rubric_sha256: string;
  pinned_at: string;
}

export interface PinMismatch {
  field: string;
  pinned: string;
  observed: string;
}

export interface BenchmarkPinVerification {
  benchmark_id: string;
  input_id: string;
  revision_id: string;
  exact_match: boolean;
  mismatches: PinMismatch[];
}

function isUnverifiedPinValue(val: string | undefined | null): boolean {
  const t = (val ?? '').trim().toLowerCase();
  return !t || t === 'unknown';
}

export function verifyBenchmarkPin(
  pinned: BenchmarkPin,
  observed: BenchmarkPin,
): BenchmarkPinVerification {
  const mismatches: PinMismatch[] = [];
  for (const field of ['provider', 'model', 'cli_version', 'rubric_sha256'] as const) {
    if (field === 'model' && (isUnverifiedPinValue(pinned[field]) || isUnverifiedPinValue(observed[field]))) {
      mismatches.push({
        field,
        pinned: isUnverifiedPinValue(pinned[field]) ? 'unverified (unknown)' : pinned[field],
        observed: isUnverifiedPinValue(observed[field]) ? 'unverified (unknown)' : observed[field],
      });
    } else if (pinned[field] !== observed[field]) {
      mismatches.push({ field, pinned: pinned[field], observed: observed[field] });
    }
  }
  const allTools = new Set([
    ...Object.keys(pinned.tool_versions ?? {}),
    ...Object.keys(observed.tool_versions ?? {}),
  ]);
  for (const tool of [...allTools].sort()) {
    const p = pinned.tool_versions?.[tool] ?? '<absent>';
    const o = observed.tool_versions?.[tool] ?? '<absent>';
    if (p !== o) {
      mismatches.push({ field: `tool:${tool}`, pinned: p, observed: o });
    }
  }
  return {
    benchmark_id: pinned.benchmark_id,
    input_id: observed.input_id,
    revision_id: observed.revision_id,
    exact_match: mismatches.length === 0,
    mismatches,
  };
}

// ---------------------------------------------------------------------------
// OT-33.08: Show environmental differences that prevent a fair comparison
// ---------------------------------------------------------------------------

export interface EvalEnvironmentSnapshot {
  input_id: string;
  revision_id: string;
  provider: string;
  model: string;
  cli_version: string;
  os_arch: string;
  base_ref: string;
  dirty_worktree: boolean | 'unknown';
  test_cmd: string;
  lint_cmd: string;
  fixture_sha256: string;
  criteria_sha256: string;
  tool_versions?: Record<string, string>;
}

export interface EnvironmentDifference {
  field: string;
  severity: 'blocking' | 'warning';
  revision_a_value: string;
  revision_b_value: string;
  impact: string;
}

export interface EnvironmentComparisonReport {
  input_id: string;
  revision_a: string;
  revision_b: string;
  fair_comparison: boolean;
  blocking_count: number;
  warning_count: number;
  differences: EnvironmentDifference[];
}

export function compareEvalEnvironments(
  envA: EvalEnvironmentSnapshot,
  envB: EvalEnvironmentSnapshot,
): EnvironmentComparisonReport {
  const diffs: EnvironmentDifference[] = [];
  const checks: [keyof EvalEnvironmentSnapshot, 'blocking' | 'warning', string][] = [
    ['provider', 'blocking', 'Different agent providers confound skill quality with provider capability.'],
    ['model', 'blocking', 'Different underlying models invalidate direct score comparison.'],
    ['base_ref', 'blocking', 'Revisions started from different repository commits.'],
    ['fixture_sha256', 'blocking', 'Fixture setup differed between compared revisions.'],
    ['criteria_sha256', 'blocking', 'Scoring rubric or weights changed between runs.'],
    ['test_cmd', 'blocking', 'Different test commands ran for each revision.'],
    ['lint_cmd', 'warning', 'Different lint commands may shift lint signals.'],
    ['cli_version', 'warning', 'Agent CLI version changed between runs.'],
    ['os_arch', 'warning', 'Different OS/architecture environments can affect tool output.'],
  ];
  const isUnverifiedBlocking = (field: keyof EvalEnvironmentSnapshot, val: string): boolean => {
    const low = val.trim().toLowerCase();
    if (!low || low === 'unknown') {
      return field === 'model' || field === 'base_ref' || field === 'fixture_sha256';
    }
    if (field === 'base_ref' && low === 'head') return true;
    return false;
  };
  for (const [field, severity, impact] of checks) {
    const aVal = String(envA[field] ?? '');
    const bVal = String(envB[field] ?? '');
    if (aVal !== bVal) {
      diffs.push({ field, severity, revision_a_value: aVal, revision_b_value: bVal, impact });
    } else if (isUnverifiedBlocking(field, aVal)) {
      diffs.push({
        field,
        severity: 'blocking',
        revision_a_value: aVal || 'unknown',
        revision_b_value: bVal || 'unknown',
        impact: `Unresolved or unrecorded ${field} (${aVal || 'unknown'}) prevents verifying a fair comparison.`,
      });
    }
  }
  if (envA.dirty_worktree !== envB.dirty_worktree) {
    diffs.push({
      field: 'dirty_worktree',
      severity: 'blocking',
      revision_a_value: String(envA.dirty_worktree),
      revision_b_value: String(envB.dirty_worktree),
      impact: 'Uncommitted local edits existed in only one revision’s worktree.',
    });
  } else if (envA.dirty_worktree === 'unknown') {
    diffs.push({
      field: 'dirty_worktree',
      severity: 'blocking',
      revision_a_value: 'unknown',
      revision_b_value: 'unknown',
      impact: 'Worktree dirty state was not recorded for either revision.',
    });
  }
  const allTools = new Set([
    ...Object.keys(envA.tool_versions ?? {}),
    ...Object.keys(envB.tool_versions ?? {}),
  ]);
  for (const tool of [...allTools].sort()) {
    const aV = envA.tool_versions?.[tool] ?? '<absent>';
    const bV = envB.tool_versions?.[tool] ?? '<absent>';
    if (aV !== bV) {
      diffs.push({
        field: `tool:${tool}`,
        severity: 'warning',
        revision_a_value: aV,
        revision_b_value: bV,
        impact: `Tool ${tool} version drifted across runs.`,
      });
    }
  }
  const blockingCount = diffs.filter((d) => d.severity === 'blocking').length;
  const warningCount = diffs.filter((d) => d.severity === 'warning').length;
  return {
    input_id: envA.input_id,
    revision_a: envA.revision_id,
    revision_b: envB.revision_id,
    fair_comparison: blockingCount === 0,
    blocking_count: blockingCount,
    warning_count: warningCount,
    differences: diffs,
  };
}

/** Classify each selected run's actual split membership (`training` vs `held_out`)
 *  independent of selection order and run train/eval duplicate detection (OT-33.04). */
export function buildTrainEvalDuplicateReport(
  runs: SkillEval[],
  similarityThreshold = 0.75,
): DuplicateTaskReport {
  const training: EvalTaskSample[] = [];
  const heldOut: EvalTaskSample[] = [];
  const isHeldOutTag = (t: string): boolean => {
    const low = t.trim().toLowerCase();
    return low === 'held-out' || low === 'held_out' || low === 'holdout' || low === 'heldout';
  };

  for (const r of runs) {
    const cfg = (r.config ?? {}) as Record<string, unknown>;
    const split = typeof cfg.split === 'string' ? cfg.split.trim().toLowerCase() : '';
    const tags = Array.isArray(cfg.tags) ? cfg.tags.filter((x): x is string => typeof x === 'string') : [];
    const lastIt = r.iterations[r.iterations.length - 1];
    const revId = lastIt ? bodyRevisionIdForIteration(r, lastIt) : `${r.source_skill}#${r.id.slice(0, 8)}`;
    const sample: EvalTaskSample = {
      id: opaqueInputIdForEval(r),
      run_id: r.id,
      revision_id: revId,
      prompt: r.task,
      tags,
    };

    const explicitHeldOut =
      cfg.is_held_out === true ||
      split === 'held_out' ||
      split === 'held-out' ||
      split === 'eval' ||
      split === 'holdout' ||
      tags.some(isHeldOutTag);
    const explicitTrain =
      split === 'training' ||
      split === 'train' ||
      cfg.is_training === true ||
      (!explicitHeldOut && r.iterations.some((it) => it.base_iter != null || Boolean(it.skill_after)));

    if (explicitHeldOut) {
      heldOut.push(sample);
    } else if (explicitTrain) {
      training.push(sample);
    }
  }

  return detectTrainEvalDuplicates(training, heldOut, similarityThreshold);
}

/** Build repeated-run score ranges grouped by full input identity and exact
 *  tested skill body revision (OT-33.05). */
export function buildRepeatedScoreRangesFromEvals(runs: SkillEval[]): ScoreRangeSummary[] {
  const samples: RepeatedRunSample[] = [];
  for (const r of runs) {
    const inputId = opaqueInputIdForEval(r);
    for (const it of r.iterations) {
      if (it.status === 'done') {
        samples.push({
          input_id: inputId,
          revision_id: bodyRevisionIdForIteration(r, it),
          run_id: `${r.id.slice(0, 6)}#i${it.iter}`,
          score: it.scoring?.composite ?? it.score,
        });
      }
    }
  }
  return computeRepeatedScoreRanges(samples);
}

/** Extract token-usage + score pairs across matched inputs and compare score
 *  improvement against token cost (OT-33.06).
 *
 *  Pairs EACH tested revision with its OWN iteration score and OWN iteration
 *  usage (via `config.iteration_token_usage`) while keeping aggregate run cost
 *  (`config.token_usage`) distinct. Never labels a later iteration's body with
 *  an earlier iteration's `best_score`! */
export function buildTokenEfficiencyFromEvals(runs: SkillEval[]): TokenEfficiencyReport[] {
  const byInput = new Map<string, RevisionCostSample[]>();
  for (const r of runs) {
    const cfg = (r.config ?? {}) as Record<string, unknown>;
    const inputId = opaqueInputIdForEval(r);
    const perIter = Array.isArray(cfg.iteration_token_usage)
      ? (cfg.iteration_token_usage as Array<Record<string, unknown>>)
      : null;

    if (perIter && perIter.length > 0) {
      const arr = byInput.get(inputId) ?? [];
      for (const row of perIter) {
        const iterNo = typeof row.iter === 'number' ? row.iter : null;
        const matchedIter = iterNo != null ? r.iterations.find((it) => it.iter === iterNo) : undefined;
        const inTok = typeof row.input_tokens === 'number' ? row.input_tokens : 0;
        const outTok = typeof row.output_tokens === 'number' ? row.output_tokens : 0;
        const costUsd = typeof row.cost_usd === 'number' ? row.cost_usd : undefined;
        const revId =
          matchedIter != null
            ? bodyRevisionIdForIteration(r, matchedIter)
            : typeof row.revision_id === 'string' && row.revision_id.trim()
              ? row.revision_id.trim()
              : `${r.source_skill}#${r.id.slice(0, 8)}#i${iterNo ?? 1}`;
        const score =
          matchedIter != null
            ? matchedIter.scoring?.composite ?? matchedIter.score
            : typeof row.score === 'number'
              ? row.score
              : 0;
        arr.push({
          input_id: inputId,
          revision_id: revId,
          score,
          input_tokens: inTok,
          output_tokens: outTok,
          cost_usd: costUsd,
        });
      }
      byInput.set(inputId, arr);
      continue;
    }

    const usage = (cfg.token_usage ?? cfg) as Record<string, unknown>;
    const inTok = typeof usage.input_tokens === 'number' ? usage.input_tokens : null;
    const outTok = typeof usage.output_tokens === 'number' ? usage.output_tokens : null;
    const costUsd = typeof usage.cost_usd === 'number' ? usage.cost_usd : undefined;
    if (inTok == null && outTok == null) continue;

    // Without per-iteration usage breakdown, only pair a single-iteration run's
    // body directly with its own iteration score (or for multi-iteration runs,
    // pick the last completed iteration and its OWN score, never mixing another
    // iteration's `best_score` onto a different skill body!).
    const doneIters = r.iterations.filter((it) => it.status === 'done');
    const selectedIt = doneIters[doneIters.length - 1] ?? r.iterations[r.iterations.length - 1];
    const revId = selectedIt
      ? bodyRevisionIdForIteration(r, selectedIt)
      : `${r.source_skill}#${r.id.slice(0, 8)}`;
    const score = selectedIt
      ? selectedIt.scoring?.composite ?? selectedIt.score
      : r.composite_score ?? r.best_score ?? 0;
    const arr = byInput.get(inputId) ?? [];
    arr.push({
      input_id: inputId,
      revision_id: revId,
      score,
      input_tokens: inTok ?? 0,
      output_tokens: outTok ?? 0,
      cost_usd: costUsd,
    });
    byInput.set(inputId, arr);
  }
  const reports: TokenEfficiencyReport[] = [];
  for (const samples of byInput.values()) {
    if (samples.length < 2) continue;
    const baseline = samples[0];
    for (let i = 1; i < samples.length; i++) {
      reports.push(compareImprovementVsTokenCost(baseline, samples[i]));
    }
  }
  return reports;
}

export * from './evalFailureAnalysis.ts';
