// Effective criteria extraction and private-safe reproducible recipe assembly
// for Skills Evaluator runs & comparisons (OT-33.25).

import type { ScoreWeights, SkillEval } from '../../lib/api/types';
import {
  bodyRevisionIdForIteration,
  opaqueInputIdForEval,
} from './evalAnalytics.ts';
import {
  buildBenchmarkPinFromEval,
  envSnapshotFromEval,
  exportReproducibleRecipe,
  type FixtureSetupSpec,
  type ReproducibleEvalRecipe,
  type ScoringCriteriaSnapshot,
} from './evalRepro.ts';

export function readRequiredChecksFromConfig(cfg: Record<string, unknown>): string[] {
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

export function readEffectiveCriteriaFromEval(e: SkillEval): ScoringCriteriaSnapshot {
  const cfg = (e.config ?? {}) as Record<string, unknown>;
  const lastIter = e.iterations[e.iterations.length - 1];
  const fallbackWeights: ScoreWeights = lastIter?.scoring?.weights ?? {
    tests: 0.35,
    lint: 0.1,
    diff: 0.15,
    review: 0.25,
    human: 0.15,
  };
  const snap = cfg.criteria_snapshot as Partial<ScoringCriteriaSnapshot> | undefined;
  const testCmd =
    (typeof snap?.test_cmd === 'string' && snap.test_cmd.trim()) ||
    (typeof cfg.test_cmd === 'string' && cfg.test_cmd.trim()) ||
    '';
  const lintCmd =
    (typeof snap?.lint_cmd === 'string' && snap.lint_cmd.trim()) ||
    (typeof cfg.lint_cmd === 'string' && cfg.lint_cmd.trim()) ||
    '';
  const rubric =
    (typeof snap?.rubric === 'string' && snap.rubric.trim()) ||
    (typeof cfg.rubric === 'string' && cfg.rubric.trim()) ||
    '';
  const snapChecks = Array.isArray(snap?.required_checks)
    ? snap.required_checks.filter((x): x is string => typeof x === 'string' && x.trim().length > 0)
    : [];
  const rawChecks = readRequiredChecksFromConfig(cfg);
  const mergedChecks = [...new Set([...snapChecks, ...rawChecks])];
  return {
    weights: snap?.weights ?? fallbackWeights,
    rubric,
    test_cmd: testCmd,
    lint_cmd: lintCmd,
    required_checks: mergedChecks,
  };
}

/** Build a complete, private-safe reproducible recipe from one or more saved
 *  evaluation runs (OT-33.25), retaining effective recorded criteria (including
 *  inherited golden commands and named check objects), recorded fixture setup,
 *  and distinct tested body revisions. */
export function buildComparisonRecipeFromEvals(runs: SkillEval[]): ReproducibleEvalRecipe | null {
  if (runs.length === 0) return null;
  const primary = runs[0];
  const cfg = (primary.config ?? {}) as Record<string, unknown>;
  const snap = envSnapshotFromEval(primary);
  const pin = buildBenchmarkPinFromEval(primary);
  const criteria = readEffectiveCriteriaFromEval(primary);

  const storedFixture = cfg.fixture_spec as Partial<FixtureSetupSpec> | undefined;
  const fallbackCmds = [
    ...(criteria.test_cmd ? [criteria.test_cmd] : []),
    ...(criteria.lint_cmd ? [criteria.lint_cmd] : []),
    ...criteria.required_checks,
  ];
  const fixture: FixtureSetupSpec = {
    fixture_id:
      typeof storedFixture?.fixture_id === 'string' && storedFixture.fixture_id.trim()
        ? storedFixture.fixture_id.trim()
        : `fixture-${primary.id}`,
    input_id:
      typeof storedFixture?.input_id === 'string' && storedFixture.input_id.trim()
        ? storedFixture.input_id.trim()
        : snap.input_id,
    base_ref:
      typeof storedFixture?.base_ref === 'string' && storedFixture.base_ref.trim()
        ? storedFixture.base_ref.trim()
        : snap.base_ref,
    seed_files: storedFixture?.seed_files ?? {},
    setup_commands:
      Array.isArray(storedFixture?.setup_commands) && storedFixture.setup_commands.length > 0
        ? storedFixture.setup_commands.filter((c): c is string => typeof c === 'string' && c.trim().length > 0)
        : fallbackCmds,
    env_vars: storedFixture?.env_vars ?? {},
  };

  const revisionsSet = new Set<string>();
  for (const r of runs) {
    if (r.iterations.length > 0) {
      for (const it of r.iterations) {
        revisionsSet.add(bodyRevisionIdForIteration(r, it));
      }
    } else {
      revisionsSet.add(`${r.source_skill}#${r.id.slice(0, 8)}`);
    }
  }

  return exportReproducibleRecipe({
    skill_name: primary.source_skill,
    revisions: [...revisionsSet],
    pin,
    criteria,
    fixture,
    examples: runs.map((r) => {
      const rCfg = (r.config ?? {}) as Record<string, unknown>;
      const rCriteria = readEffectiveCriteriaFromEval(r);
      return {
        id: opaqueInputIdForEval(r),
        prompt: r.task,
        language: typeof rCfg.language === 'string' && rCfg.language.trim() ? rCfg.language.trim() : 'unknown',
        task_type: typeof rCfg.task_type === 'string' && rCfg.task_type.trim() ? rCfg.task_type.trim() : r.mode || 'eval',
        private: rCfg.private === true,
        test_cmd: rCriteria.test_cmd || criteria.test_cmd,
      };
    }),
  });
}
