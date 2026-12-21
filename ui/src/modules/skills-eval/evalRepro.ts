// Skills Evaluator reproducibility, criteria invalidation, shared fixtures,
// single-edit attribution, language×task breakdown, and private-safe recipe
// export (OT-33.11, OT-33.22 .. OT-33.25).
// Re-exported by `evalAnalytics.ts`.

import type { ScoreWeights, SkillEval } from '../../lib/api/types';
import {
  bodyRevisionIdForIteration,
  deterministicFingerprint,
  opaqueInputIdForEval,
  type BenchmarkPin,
  type EvalEnvironmentSnapshot,
} from './evalAnalytics.ts';

function stripYamlFrontmatter(skill: string): string {
  const lines = skill.split('\n');
  if (lines[0]?.trim() !== '---') return skill;
  for (let i = 1; i < lines.length; i++) {
    if (lines[i].trim() === '---') {
      return lines.slice(i + 1).join('\n');
    }
  }
  return skill;
}

function countContiguousEditHunks(before: string, after: string): number {
  const a = stripYamlFrontmatter(before)
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
  const b = stripYamlFrontmatter(after)
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);
  const n = a.length;
  const m = b.length;
  const lcs: number[][] = Array.from({ length: n + 1 }, () => Array(m + 1).fill(0));
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      lcs[i][j] = a[i] === b[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
    }
  }
  let i = 0;
  let j = 0;
  let hunks = 0;
  let inHunk = false;
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      inHunk = false;
      i++;
      j++;
    } else {
      if (!inHunk) {
        hunks++;
        inHunk = true;
      }
      if (lcs[i + 1][j] >= lcs[i][j + 1]) i++;
      else j++;
    }
  }
  if ((i < n || j < m) && !inHunk) hunks++;
  return hunks;
}

// ---------------------------------------------------------------------------
// OT-33.11: Track behavior changes attributable to one instruction edit
// ---------------------------------------------------------------------------

export interface SingleEditOutcome {
  input_id: string;
  revision_id: string;
  score: number;
  tests_passed: boolean;
  findings: string[];
}

export interface InstructionEditAttribution {
  input_id: string;
  from_revision: string;
  to_revision: string;
  single_edit_isolated: boolean;
  added_instructions: string[];
  removed_instructions: string[];
  score_delta: number;
  tests_changed: 'fixed' | 'regressed' | 'stayed_passing' | 'stayed_failing';
  resolved_findings: string[];
  introduced_findings: string[];
  attribution_confidence: 'high' | 'medium' | 'low';
  summary: string;
}

export function trackSingleEditBehaviorChanges(
  beforeSkill: string,
  afterSkill: string,
  beforeOutcome: SingleEditOutcome,
  afterOutcome: SingleEditOutcome,
): InstructionEditAttribution {
  const bSet = new Set(beforeSkill.split('\n').map((l) => l.trim()).filter(Boolean));
  const aSet = new Set(afterSkill.split('\n').map((l) => l.trim()).filter(Boolean));
  const added = [...aSet].filter((l) => !bSet.has(l)).sort();
  const removed = [...bSet].filter((l) => !aSet.has(l)).sort();
  const inputsMatched =
    Boolean(beforeOutcome.input_id?.trim()) &&
    beforeOutcome.input_id.trim() === afterOutcome.input_id.trim();
  const hunkCount = countContiguousEditHunks(beforeSkill, afterSkill);
  const singleEditIsolated = inputsMatched && hunkCount === 1 && added.length + removed.length > 0;

  const oldF = new Set(beforeOutcome.findings);
  const newF = new Set(afterOutcome.findings);
  const resolved = [...oldF].filter((f) => !newF.has(f)).sort();
  const introduced = [...newF].filter((f) => !oldF.has(f)).sort();
  const scoreDelta = afterOutcome.score - beforeOutcome.score;
  const testsChanged: InstructionEditAttribution['tests_changed'] =
    !beforeOutcome.tests_passed && afterOutcome.tests_passed
      ? 'fixed'
      : beforeOutcome.tests_passed && !afterOutcome.tests_passed
        ? 'regressed'
        : afterOutcome.tests_passed
          ? 'stayed_passing'
          : 'stayed_failing';

  const confidence: InstructionEditAttribution['attribution_confidence'] =
    singleEditIsolated && (Math.abs(scoreDelta) >= 5 || resolved.length > 0 || introduced.length > 0)
      ? 'high'
      : singleEditIsolated
        ? 'medium'
        : 'low';

  const mismatchNote = !inputsMatched
    ? ` (mismatched inputs: ${beforeOutcome.input_id} vs ${afterOutcome.input_id})`
    : hunkCount > 1
      ? ` (${hunkCount} separate instruction edit hunks — not isolated)`
      : '';

  return {
    input_id: afterOutcome.input_id,
    from_revision: beforeOutcome.revision_id,
    to_revision: afterOutcome.revision_id,
    single_edit_isolated: singleEditIsolated,
    added_instructions: added,
    removed_instructions: removed,
    score_delta: scoreDelta,
    tests_changed: testsChanged,
    resolved_findings: resolved,
    introduced_findings: introduced,
    attribution_confidence: confidence,
    summary: `Edit ${beforeOutcome.revision_id} → ${afterOutcome.revision_id} on ${afterOutcome.input_id}: score ${scoreDelta >= 0 ? '+' : ''}${scoreDelta.toFixed(1)}, tests ${testsChanged}, ${resolved.length} resolved, ${introduced.length} introduced${mismatchNote}.`,
  };
}

// ---------------------------------------------------------------------------
// OT-33.22: Mark evaluations invalidated by changed scoring criteria
// ---------------------------------------------------------------------------

export interface ScoringCriteriaSnapshot {
  weights: ScoreWeights;
  rubric: string;
  test_cmd: string;
  lint_cmd: string;
  required_checks: string[];
}

export interface CriteriaInvalidationStatus {
  input_id: string;
  revision_id: string;
  invalidated: boolean;
  recorded_fingerprint: string;
  current_fingerprint: string;
  changed_fields: string[];
  reason: string;
}

export function scoringCriteriaFingerprint(c: ScoringCriteriaSnapshot): string {
  const checks = [...(c.required_checks ?? [])].sort().join('\u001f');
  const payload = [
    `t=${c.weights.tests.toFixed(4)}`,
    `l=${c.weights.lint.toFixed(4)}`,
    `d=${c.weights.diff.toFixed(4)}`,
    `r=${c.weights.review.toFixed(4)}`,
    `h=${c.weights.human.toFixed(4)}`,
    `rubric=${c.rubric.trim()}`,
    `test=${c.test_cmd.trim()}`,
    `lint=${c.lint_cmd.trim()}`,
    `checks=${checks}`,
  ].join('|');
  return deterministicFingerprint(payload);
}

export function checkCriteriaInvalidation(
  inputId: string,
  revisionId: string,
  recorded: ScoringCriteriaSnapshot,
  current: ScoringCriteriaSnapshot,
): CriteriaInvalidationStatus {
  const recFp = scoringCriteriaFingerprint(recorded);
  const curFp = scoringCriteriaFingerprint(current);
  const changed: string[] = [];
  if (
    Math.abs(recorded.weights.tests - current.weights.tests) > 1e-6 ||
    Math.abs(recorded.weights.lint - current.weights.lint) > 1e-6 ||
    Math.abs(recorded.weights.diff - current.weights.diff) > 1e-6 ||
    Math.abs(recorded.weights.review - current.weights.review) > 1e-6 ||
    Math.abs(recorded.weights.human - current.weights.human) > 1e-6
  ) {
    changed.push('weights');
  }
  if (recorded.rubric.trim() !== current.rubric.trim()) changed.push('rubric');
  if (recorded.test_cmd.trim() !== current.test_cmd.trim()) changed.push('test_cmd');
  if (recorded.lint_cmd.trim() !== current.lint_cmd.trim()) changed.push('lint_cmd');
  const rChk = [...recorded.required_checks].sort().join('\u001f');
  const cChk = [...current.required_checks].sort().join('\u001f');
  if (rChk !== cChk) changed.push('required_checks');

  const invalidated = recFp !== curFp;
  return {
    input_id: inputId,
    revision_id: revisionId,
    invalidated,
    recorded_fingerprint: recFp,
    current_fingerprint: curFp,
    changed_fields: changed,
    reason: invalidated
      ? `Invalidated by changed scoring criteria (${changed.join(', ')}) — re-score before comparing or promoting.`
      : 'Scoring criteria match current active configuration.',
  };
}

// ---------------------------------------------------------------------------
// OT-33.23: Reuse identical fixture setup across competing skill versions
// ---------------------------------------------------------------------------

export interface FixtureSetupSpec {
  fixture_id: string;
  input_id: string;
  base_ref: string;
  seed_files: Record<string, string>;
  setup_commands: string[];
  env_vars: Record<string, string>;
}

export interface RevisionFixtureBinding {
  revision_id: string;
  input_id: string;
  observed_setup_sha256: string;
}

export interface SharedFixtureVerification {
  fixture_id: string;
  input_id: string;
  canonical_setup_sha256: string;
  reused_identical: boolean;
  matched_revisions: string[];
  drifted_revisions: string[];
}

export function computeFixtureSetupHash(spec: FixtureSetupSpec): string {
  const parts: string[] = [spec.fixture_id, spec.base_ref];
  for (const k of Object.keys(spec.seed_files ?? {}).sort()) {
    parts.push(`f:${k}=${spec.seed_files[k]}`);
  }
  for (const cmd of spec.setup_commands ?? []) {
    parts.push(`c:${cmd}`);
  }
  for (const k of Object.keys(spec.env_vars ?? {}).sort()) {
    parts.push(`e:${k}=${spec.env_vars[k]}`);
  }
  return deterministicFingerprint(parts.join('\u0000'));
}

export function verifyReusedFixtureSetup(
  spec: FixtureSetupSpec,
  bindings: RevisionFixtureBinding[],
): SharedFixtureVerification {
  const baseRef = (spec.base_ref ?? '').trim().toLowerCase();
  const baseRefValid = Boolean(baseRef) && baseRef !== 'head' && baseRef !== 'unknown';
  const expected = computeFixtureSetupHash(spec);
  const matched: string[] = [];
  const drifted: string[] = [];
  for (const b of bindings) {
    const obs = (b.observed_setup_sha256 ?? '').trim();
    const obsValid = Boolean(obs) && obs.toLowerCase() !== 'unknown';
    if (baseRefValid && obsValid && obs === expected) matched.push(b.revision_id);
    else drifted.push(b.revision_id);
  }
  return {
    fixture_id: spec.fixture_id,
    input_id: spec.input_id,
    canonical_setup_sha256: expected,
    reused_identical: baseRefValid && matched.length > 0 && drifted.length === 0,
    matched_revisions: matched,
    drifted_revisions: drifted,
  };
}

/** Verify competing runs directly against their persisted fixture bindings (OT-33.23). */
export function verifyReusedFixtureAcrossEvals(runs: SkillEval[]): SharedFixtureVerification | null {
  if (runs.length < 2) return null;
  const first = runs[0];
  const cfg0 = (first.config ?? {}) as Record<string, unknown>;
  const specObj = cfg0.fixture_spec as FixtureSetupSpec | undefined;
  const env0 = envSnapshotFromEval(first);
  const spec: FixtureSetupSpec = specObj && typeof specObj.base_ref === 'string'
    ? specObj
    : {
        fixture_id: `fixture-${env0.input_id}`,
        input_id: env0.input_id,
        base_ref: env0.base_ref,
        seed_files: {},
        setup_commands: env0.test_cmd ? [env0.test_cmd] : [],
        env_vars: {},
      };
  const expectedFromServer = typeof cfg0.fixture_sha256 === 'string' ? cfg0.fixture_sha256.trim() : '';
  const baseRef = (spec.base_ref ?? '').trim().toLowerCase();
  const baseRefValid = Boolean(baseRef) && baseRef !== 'head' && baseRef !== 'unknown';
  const canonical =
    expectedFromServer && expectedFromServer.toLowerCase() !== 'unknown'
      ? expectedFromServer
      : computeFixtureSetupHash(spec);
  const matched: string[] = [];
  const drifted: string[] = [];
  for (const r of runs) {
    const env = envSnapshotFromEval(r);
    const obs = env.fixture_sha256.trim();
    const rBase = env.base_ref.trim().toLowerCase();
    const rValid = Boolean(obs) && obs.toLowerCase() !== 'unknown' && Boolean(rBase) && rBase !== 'head' && rBase !== 'unknown';
    if (baseRefValid && rValid && obs === canonical && rBase === baseRef) {
      matched.push(env.revision_id);
    } else {
      drifted.push(env.revision_id);
    }
  }
  return {
    fixture_id: spec.fixture_id,
    input_id: spec.input_id,
    canonical_setup_sha256: canonical,
    reused_identical: baseRefValid && matched.length > 0 && drifted.length === 0,
    matched_revisions: matched,
    drifted_revisions: drifted,
  };
}

// ---------------------------------------------------------------------------
// OT-33.24: Highlight performance differences by language and task type
// ---------------------------------------------------------------------------

export interface LanguageTaskSample {
  input_id: string;
  language: string;
  task_type: string;
  revision_a: string;
  score_a: number;
  revision_b: string;
  score_b: number;
}

export interface LanguageTaskBucket {
  language: string;
  task_type: string;
  revision_a: string;
  revision_b: string;
  count: number;
  input_ids: string[];
  mean_a: number;
  mean_b: number;
  delta: number;
  highlight: 'gain' | 'regression' | 'neutral';
}

export interface LanguageTaskBreakdown {
  revision_a: string;
  revision_b: string;
  buckets: LanguageTaskBucket[];
  biggest_gain: string | null;
  biggest_regression: string | null;
}

export function breakdownByLanguageAndTask(samples: LanguageTaskSample[]): LanguageTaskBreakdown {
  const revA = samples[0]?.revision_a ?? '';
  const revB = samples[0]?.revision_b ?? '';
  const grouped = new Map<string, { language: string; task_type: string; rows: LanguageTaskSample[] }>();
  for (const s of samples) {
    const language = s.language.trim().toLowerCase() || 'unknown';
    const taskType = s.task_type.trim().toLowerCase() || 'general';
    const key = `${language}\u0000${taskType}`;
    let bucket = grouped.get(key);
    if (!bucket) {
      bucket = { language, task_type: taskType, rows: [] };
      grouped.set(key, bucket);
    }
    bucket.rows.push(s);
  }
  const buckets: LanguageTaskBucket[] = [];
  for (const b of grouped.values()) {
    const count = b.rows.length;
    const meanA = b.rows.reduce((sum, r) => sum + r.score_a, 0) / count;
    const meanB = b.rows.reduce((sum, r) => sum + r.score_b, 0) / count;
    const delta = meanB - meanA;
    const highlight: LanguageTaskBucket['highlight'] =
      delta >= 5 ? 'gain' : delta <= -5 ? 'regression' : 'neutral';
    buckets.push({
      language: b.language,
      task_type: b.task_type,
      revision_a: b.rows[0]?.revision_a ?? revA,
      revision_b: b.rows[0]?.revision_b ?? revB,
      count,
      input_ids: b.rows.map((r) => r.input_id),
      mean_a: meanA,
      mean_b: meanB,
      delta,
      highlight,
    });
  }
  buckets.sort((a, b) => a.language.localeCompare(b.language) || a.task_type.localeCompare(b.task_type));
  const gains = buckets.filter((b) => b.delta > 0).sort((a, b) => b.delta - a.delta);
  const regs = buckets.filter((b) => b.delta < 0).sort((a, b) => a.delta - b.delta);
  return {
    revision_a: revA,
    revision_b: revB,
    buckets,
    biggest_gain: gains[0] ? `${gains[0].language}/${gains[0].task_type} (+${gains[0].delta.toFixed(1)})` : null,
    biggest_regression: regs[0] ? `${regs[0].language}/${regs[0].task_type} (${regs[0].delta.toFixed(1)})` : null,
  };
}

/** Join ALL selected runs by exact input identity across two compared revisions
 *  and resolve actual language & task_type labels (OT-33.24). Selects BOTH the
 *  revision ID AND score from the SAME tested iteration (never mixing another
 *  iteration's `best_score` with the last iteration's body!). */
export function buildLanguageTaskBreakdownFromEvals(runs: SkillEval[]): LanguageTaskBreakdown {
  const byInput = new Map<string, SkillEval[]>();
  for (const r of runs) {
    const key = opaqueInputIdForEval(r);
    const list = byInput.get(key) ?? [];
    list.push(r);
    byInput.set(key, list);
  }
  const pickIter = (r: SkillEval) => {
    const done = r.iterations.filter((it) => it.status === 'done');
    return done[done.length - 1] ?? r.iterations[r.iterations.length - 1] ?? null;
  };
  const revAndScore = (r: SkillEval): { rev: string; score: number } => {
    const it = pickIter(r);
    if (it) {
      return {
        rev: bodyRevisionIdForIteration(r, it),
        score: it.scoring?.composite ?? it.score,
      };
    }
    return {
      rev: r.source_skill,
      score: r.composite_score ?? r.best_score ?? 0,
    };
  };
  let canonicalRevA: string | null = null;
  let canonicalRevB: string | null = null;
  const samples: LanguageTaskSample[] = [];
  for (const [inputId, group] of byInput.entries()) {
    if (group.length < 2) continue;
    let a = group[0];
    let b = group[1];
    let pairA = revAndScore(a);
    let pairB = revAndScore(b);
    if (canonicalRevA == null || canonicalRevB == null) {
      canonicalRevA = pairA.rev;
      canonicalRevB = pairB.rev;
    } else if (pairA.rev === canonicalRevB && pairB.rev === canonicalRevA) {
      [a, b] = [b, a];
      [pairA, pairB] = [pairB, pairA];
    }
    const cfgA = (a.config ?? {}) as Record<string, unknown>;
    const cfgB = (b.config ?? {}) as Record<string, unknown>;
    const pickStr = (...vals: unknown[]): string => {
      for (const v of vals) {
        if (typeof v === 'string' && v.trim() && v.trim().toLowerCase() !== 'auto') return v.trim();
      }
      return '';
    };
    const language = pickStr(cfgA.language, cfgB.language) || 'unknown';
    const taskType = pickStr(cfgA.task_type, cfgB.task_type) || a.mode || 'eval';
    samples.push({
      input_id: inputId,
      language,
      task_type: taskType,
      revision_a: pairA.rev,
      score_a: pairA.score,
      revision_b: pairB.rev,
      score_b: pairB.score,
    });
  }
  return breakdownByLanguageAndTask(samples);
}

// ---------------------------------------------------------------------------
// OT-33.25: Export a reproducible evaluation recipe without private examples
// ---------------------------------------------------------------------------

export interface RecipeExampleInput {
  id: string;
  prompt: string;
  language: string;
  task_type: string;
  private?: boolean;
  test_cmd?: string;
}

export interface RecipeExportRequest {
  skill_name: string;
  revisions: string[];
  pin: BenchmarkPin;
  criteria: ScoringCriteriaSnapshot;
  fixture: FixtureSetupSpec;
  examples: RecipeExampleInput[];
}

export interface ReproducibleEvalRecipe {
  schema_version: number;
  skill_name: string;
  revisions: string[];
  benchmark_pin: BenchmarkPin;
  criteria_fingerprint: string;
  criteria: ScoringCriteriaSnapshot;
  fixture_setup_sha256: string;
  fixture_base_ref: string;
  fixture_setup_commands: string[];
  included_examples: RecipeExampleInput[];
  included_example_ids: string[];
  redacted_private_count: number;
  recipe_sha256: string;
}

export function sanitizePublicRecipeText(raw: string): string {
  return raw
    .replace(/(?:\/Users\/|\/home\/|C:\\Users\\)[^\s"'`,);]+/g, '<redacted-local-path>')
    .replace(/(?:sk-|ghp_|xoxb-|Bearer\s+)[^\s"'`,);]+/g, '<redacted-secret>');
}

export function exportReproducibleRecipe(req: RecipeExportRequest): ReproducibleEvalRecipe {
  const included: RecipeExampleInput[] = [];
  let redactedPrivateCount = 0;
  for (const ex of req.examples) {
    if (ex.private) {
      redactedPrivateCount++;
      continue;
    }
    included.push({
      id: ex.id,
      prompt: sanitizePublicRecipeText(ex.prompt),
      language: ex.language,
      task_type: ex.task_type,
      private: false,
      test_cmd: sanitizePublicRecipeText(ex.test_cmd ?? ''),
    });
  }
  const includedIds = included.map((e) => e.id);
  const sanitizedCriteria: ScoringCriteriaSnapshot = {
    weights: req.criteria.weights,
    rubric: sanitizePublicRecipeText(req.criteria.rubric ?? ''),
    test_cmd: sanitizePublicRecipeText(req.criteria.test_cmd ?? ''),
    lint_cmd: sanitizePublicRecipeText(req.criteria.lint_cmd ?? ''),
    required_checks: (req.criteria.required_checks ?? []).map(sanitizePublicRecipeText),
  };
  const criteriaFp = scoringCriteriaFingerprint(sanitizedCriteria);
  const fixtureSha = computeFixtureSetupHash(req.fixture);
  const cmds = (req.fixture.setup_commands ?? []).map(sanitizePublicRecipeText);
  const privatePrompts = req.examples
    .filter((e) => e.private && e.prompt.trim())
    .map((e) => e.prompt.trim());
  const leaksPrivatePrompt = (text: string): boolean => {
    const t = text.trim();
    if (!t) return false;
    return privatePrompts.some((p) => t.includes(p) || p.startsWith(t));
  };
  const sanitizedPin: BenchmarkPin = {
    ...req.pin,
    input_id: leaksPrivatePrompt(req.pin.input_id)
      ? `redacted-${req.pin.benchmark_id}`
      : sanitizePublicRecipeText(req.pin.input_id),
  };
  const recipeSha = deterministicFingerprint(
    [req.skill_name, req.revisions.join(','), criteriaFp, fixtureSha, includedIds.join(',')].join('|'),
  );
  return {
    schema_version: 1,
    skill_name: req.skill_name,
    revisions: [...req.revisions],
    benchmark_pin: sanitizedPin,
    criteria_fingerprint: criteriaFp,
    criteria: sanitizedCriteria,
    fixture_setup_sha256: fixtureSha,
    fixture_base_ref: sanitizePublicRecipeText(req.fixture.base_ref),
    fixture_setup_commands: cmds,
    included_examples: included,
    included_example_ids: includedIds,
    redacted_private_count: redactedPrivateCount,
    recipe_sha256: recipeSha,
  };
}

function readToolVersions(cfg: Record<string, unknown>): Record<string, string> {
  const raw = cfg.tool_versions;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (typeof v === 'string' && v.trim()) out[k] = v.trim();
  }
  return out;
}

function readRequiredChecks(cfg: Record<string, unknown>): string[] {
  if (!Array.isArray(cfg.required_checks)) return [];
  const out: string[] = [];
  for (const item of cfg.required_checks) {
    if (typeof item === 'string' && item.trim()) out.push(item.trim());
    else if (item && typeof item === 'object') {
      const obj = item as Record<string, unknown>;
      const cmd = typeof obj.cmd === 'string' ? obj.cmd.trim() : '';
      const name = typeof obj.name === 'string' ? obj.name.trim() : '';
      if (cmd) out.push(name ? `${name}: ${cmd}` : cmd);
    }
  }
  return out;
}

/** Build a real BenchmarkPin from a saved evaluation run (OT-33.07). */
export function buildBenchmarkPinFromEval(e: SkillEval): BenchmarkPin {
  const cfg = (e.config ?? {}) as Record<string, unknown>;
  const snap = envSnapshotFromEval(e);
  const storedPin = cfg.benchmark_pin as Partial<BenchmarkPin> | undefined;
  return {
    benchmark_id: storedPin?.benchmark_id || e.id,
    input_id: snap.input_id,
    revision_id: snap.revision_id,
    provider: snap.provider,
    model: snap.model,
    cli_version: snap.cli_version,
    tool_versions: snap.tool_versions ?? {},
    rubric_sha256: snap.criteria_sha256,
    pinned_at: storedPin?.pinned_at || e.created_at,
  };
}

/** Extract server-evaluated or locally computed criteria invalidation status (OT-33.22). */
export function extractCriteriaStatusFromEval(
  e: SkillEval,
  activeCriteria?: ScoringCriteriaSnapshot | null,
): CriteriaInvalidationStatus | null {
  const cfg = (e.config ?? {}) as Record<string, unknown>;
  const serverStatus = cfg.criteria_status as CriteriaInvalidationStatus | undefined;
  if (serverStatus && typeof serverStatus.invalidated === 'boolean') {
    return serverStatus;
  }
  if (!activeCriteria) return null;
  const recorded = cfg.criteria_snapshot as ScoringCriteriaSnapshot | undefined;
  if (!recorded || !recorded.weights) return null;
  const lastIt = e.iterations[e.iterations.length - 1];
  const revId = lastIt ? bodyRevisionIdForIteration(e, lastIt) : `${e.source_skill}#${e.id.slice(0, 8)}`;
  return checkCriteriaInvalidation(opaqueInputIdForEval(e), revId, recorded, activeCriteria);
}

import {
  readEffectiveCriteriaFromEval,
  buildComparisonRecipeFromEvals,
} from './evalRecipe.ts';
export { buildComparisonRecipeFromEvals, readEffectiveCriteriaFromEval };

/** Helper used by CompareView to derive an EnvironmentSnapshot directly from a SkillEval.
 *  Uses opaque input IDs (never raw prompt slices) and marks unrecorded evidence
 *  explicitly as `'unknown'` rather than synthesizing fake matching defaults
 *  (OT-33.07, OT-33.08, OT-33.23, OT-33.25). */
export function envSnapshotFromEval(e: SkillEval): EvalEnvironmentSnapshot {
  const cfg = (e.config ?? {}) as Record<string, unknown>;
  const lastIter = e.iterations[e.iterations.length - 1];
  const criteria = readEffectiveCriteriaFromEval(e);
  const testCmd = criteria.test_cmd;
  const lintCmd = criteria.lint_cmd;
  const resolvedCommit =
    typeof cfg.resolved_commit === 'string' && cfg.resolved_commit.trim()
      ? cfg.resolved_commit.trim()
      : typeof cfg.base_ref === 'string' && cfg.base_ref.trim()
        ? cfg.base_ref.trim()
        : 'unknown';
  const recordedFixtureSha =
    typeof cfg.fixture_sha256 === 'string' && cfg.fixture_sha256.trim()
      ? cfg.fixture_sha256.trim()
      : 'unknown';
  const recordedCriteriaSha =
    typeof cfg.criteria_sha256 === 'string' && cfg.criteria_sha256.trim()
      ? cfg.criteria_sha256.trim()
      : scoringCriteriaFingerprint(criteria);
  const opaqueInputId = opaqueInputIdForEval(e);
  const revisionId = lastIter
    ? bodyRevisionIdForIteration(e, lastIter)
    : `${e.source_skill}#${e.id.slice(0, 8)}`;

  return {
    input_id: opaqueInputId,
    revision_id: revisionId,
    provider: e.impl_cli || 'score_only',
    model: typeof cfg.model === 'string' && cfg.model.trim() ? cfg.model.trim() : 'unknown',
    cli_version: typeof cfg.cli_version === 'string' && cfg.cli_version.trim() ? cfg.cli_version.trim() : 'unknown',
    os_arch: typeof cfg.os_arch === 'string' && cfg.os_arch.trim() ? cfg.os_arch.trim() : 'unknown',
    base_ref: resolvedCommit,
    dirty_worktree: typeof cfg.dirty_worktree === 'boolean' ? cfg.dirty_worktree : 'unknown',
    test_cmd: testCmd,
    lint_cmd: lintCmd,
    fixture_sha256: recordedFixtureSha,
    criteria_sha256: recordedCriteriaSha,
    tool_versions: readToolVersions(cfg),
  };
}
