import test from 'node:test';
import assert from 'node:assert/strict';

import {
  bodyRevisionIdForIteration,
  breakdownByLanguageAndTask,
  buildBenchmarkPinFromEval,
  buildComparisonRecipeFromEvals,
  buildLanguageTaskBreakdownFromEvals,
  buildRepeatedScoreRangesFromEvals,
  buildTokenEfficiencyFromEvals,
  buildTrainEvalDuplicateReport,
  captureMinimalFailingInput,
  checkCriteriaInvalidation,
  classifyEvalFailure,
  compareEvalEnvironments,
  compareImprovementVsTokenCost,
  computeFixtureSetupHash,
  computeRepeatedScoreRanges,
  detectTrainEvalDuplicates,
  envSnapshotFromEval,
  exportReproducibleRecipe,
  extractCriteriaStatusFromEval,
  opaqueInputIdForEval,
  scoringCriteriaFingerprint,
  trackSingleEditBehaviorChanges,
  verifyBenchmarkPin,
  verifyReusedFixtureAcrossEvals,
  verifyReusedFixtureSetup,
  type BenchmarkPin,
  type EvalEnvironmentSnapshot,
  type FixtureSetupSpec,
  type ScoringCriteriaSnapshot,
} from '../src/modules/skills-eval/evalAnalytics.ts';
import {
  buildMinimalFailureForIteration,
  buildRecipeJsonForRun,
} from '../src/modules/skills-eval/runDetailHelpers.ts';
import { renderSvelteComponent } from './svelteRenderHarness.ts';

import {
  applySelectedHunks,
  canApproveHunkPlan,
  compareLocalVsUpstream,
  detectObsoleteExamples,
  diffToolPermissions,
  explainSkillSelection,
  filterRejectedSuggestions,
  isProjectExcluded,
  loadAuthoritativeHunkPlan,
  normalizeProvenanceResponse,
  previewTriggerCollisions,
  resolveMemoryRewriteProvenance,
  splitInstructionHunks,
  suggestionFingerprint,
  summarizeUpstreamCustomizations,
  verifyArchiveScripts,
  type SkillDescriptor,
} from '../src/modules/skills-lab/skillGovernance.ts';
import type { SkillEval } from '../src/lib/api/types.ts';

const DEFAULT_WEIGHTS = { tests: 0.35, lint: 0.1, diff: 0.15, review: 0.25, human: 0.15 };

test('OT-33.04: detects duplicate tasks across training and evaluation sets with exact input & revisions', () => {
  const train = [
    {
      id: 'ex-retry-429',
      revision_id: 'retry-skill@1.0.0',
      prompt: 'Implement exponential backoff retry honoring Retry-After for HTTP 429 responses.',
    },
  ];
  const evaluation = [
    {
      id: 'ex-retry-429-heldout',
      revision_id: 'retry-skill@2.0.0',
      prompt: 'implement exponential backoff retry honoring retry-after for http 429 responses',
    },
    {
      id: 'ex-clean-sql',
      revision_id: 'retry-skill@2.0.0',
      prompt: 'Add an append-only SQLite migration for webhook delivery audit logs.',
    },
  ];
  const rep = detectTrainEvalDuplicates(train, evaluation, 0.75);
  assert.equal(rep.contamination_detected, true);
  assert.equal(rep.duplicate_count, 1);
  assert.equal(rep.matches[0].training_id, 'ex-retry-429');
  assert.equal(rep.matches[0].training_revision, 'retry-skill@1.0.0');
  assert.equal(rep.matches[0].eval_id, 'ex-retry-429-heldout');
  assert.equal(rep.matches[0].eval_revision, 'retry-skill@2.0.0');
  assert.equal(rep.matches[0].match_kind, 'exact');
  assert.equal(rep.matches[0].similarity, 1);
});

test('OT-33.05: shows score ranges over repeated runs with identical inputs for two revisions', () => {
  const ranges = computeRepeatedScoreRanges([
    { input_id: 'ex-auth-01', revision_id: 'auth-skill@1.0.0', run_id: 'r1', score: 68 },
    { input_id: 'ex-auth-01', revision_id: 'auth-skill@1.0.0', run_id: 'r2', score: 80 },
    { input_id: 'ex-auth-01', revision_id: 'auth-skill@1.0.0', run_id: 'r3', score: 92 },
    { input_id: 'ex-auth-01', revision_id: 'auth-skill@2.0.0', run_id: 'r4', score: 89 },
    { input_id: 'ex-auth-01', revision_id: 'auth-skill@2.0.0', run_id: 'r5', score: 91 },
    { input_id: 'ex-auth-01', revision_id: 'auth-skill@2.0.0', run_id: 'r6', score: 93 },
  ]);
  assert.equal(ranges.length, 2);
  const revA = ranges.find((r) => r.revision_id === 'auth-skill@1.0.0')!;
  const revB = ranges.find((r) => r.revision_id === 'auth-skill@2.0.0')!;
  assert.equal(revA.input_id, 'ex-auth-01');
  assert.equal(revA.min, 68);
  assert.equal(revA.median, 80);
  assert.equal(revA.max, 92);
  assert.equal(revA.range, 24);
  assert.equal(revB.input_id, 'ex-auth-01');
  assert.equal(revB.min, 89);
  assert.equal(revB.median, 91);
  assert.equal(revB.max, 93);
  assert.equal(revB.range, 4);
  assert.ok(revB.std_dev < revA.std_dev);
});

test('OT-33.06: compares quality improvement against extra token cost across two revisions', () => {
  const baseline = {
    input_id: 'ex-cost-01',
    revision_id: 'review-skill@1.0.0',
    score: 80,
    input_tokens: 2000,
    output_tokens: 1000,
    cost_usd: 0.03,
  };
  const costlyRev = {
    input_id: 'ex-cost-01',
    revision_id: 'review-skill@2.0.0-verbose',
    score: 82,
    input_tokens: 9000,
    output_tokens: 4000,
    cost_usd: 0.14,
  };
  const eff = compareImprovementVsTokenCost(baseline, costlyRev);
  assert.equal(eff.input_id, 'ex-cost-01');
  assert.equal(eff.baseline_revision, 'review-skill@1.0.0');
  assert.equal(eff.candidate_revision, 'review-skill@2.0.0-verbose');
  assert.equal(eff.score_delta, 2);
  assert.equal(eff.token_delta, 10000);
  assert.equal(eff.verdict, 'costly_gain');
  assert.ok(Math.abs((eff.points_per_1k_extra_tokens ?? 0) - 0.2) < 1e-9);
});

test('OT-33.07: pins model and tool versions used by a benchmark and flags version drift', () => {
  const pinned: BenchmarkPin = {
    benchmark_id: 'bench-retry',
    input_id: 'ex-pin-01',
    revision_id: 'retry-skill@1.0.0',
    provider: 'claude',
    model: 'claude-sonnet-4-5',
    cli_version: '1.0.12',
    tool_versions: { rustc: '1.82.0', node: '22.11.0' },
    rubric_sha256: 'rubric-v1',
    pinned_at: '2026-12-20T00:00:00Z',
  };
  const revBRun: BenchmarkPin = {
    ...pinned,
    revision_id: 'retry-skill@2.0.0',
    model: 'claude-opus-4-5',
    tool_versions: { rustc: '1.82.0', node: '23.0.0' },
  };
  const matchSelf = verifyBenchmarkPin(pinned, pinned);
  assert.equal(matchSelf.exact_match, true);
  assert.equal(matchSelf.mismatches.length, 0);

  const drifted = verifyBenchmarkPin(pinned, revBRun);
  assert.equal(drifted.exact_match, false);
  assert.equal(drifted.input_id, 'ex-pin-01');
  assert.equal(drifted.revision_id, 'retry-skill@2.0.0');
  assert.deepEqual(
    drifted.mismatches.map((m) => m.field),
    ['model', 'tool:node'],
  );
});

test('OT-33.08: shows blocking environmental differences preventing a fair comparison', () => {
  const envA: EvalEnvironmentSnapshot = {
    input_id: 'ex-fair-01',
    revision_id: 'deploy-skill@1.0.0',
    provider: 'claude',
    model: 'claude-sonnet-4-5',
    cli_version: '1.0.12',
    os_arch: 'macos-arm64',
    base_ref: 'commit-aaa111',
    dirty_worktree: false,
    test_cmd: 'cargo test',
    lint_cmd: 'cargo clippy',
    fixture_sha256: 'fix-hash-1',
    criteria_sha256: 'crit-hash-1',
  };
  const envB: EvalEnvironmentSnapshot = {
    ...envA,
    revision_id: 'deploy-skill@2.0.0',
    model: 'gpt-5',
    base_ref: 'commit-bbb222',
    dirty_worktree: true,
  };
  const cmp = compareEvalEnvironments(envA, envB);
  assert.equal(cmp.fair_comparison, false);
  assert.equal(cmp.input_id, 'ex-fair-01');
  assert.equal(cmp.revision_a, 'deploy-skill@1.0.0');
  assert.equal(cmp.revision_b, 'deploy-skill@2.0.0');
  assert.equal(cmp.blocking_count, 3);
  assert.deepEqual(
    cmp.differences.map((d) => d.field),
    ['model', 'base_ref', 'dirty_worktree'],
  );
});

test('OT-33.09: distinguishes infrastructure failures from quality failures on the same input', () => {
  const infra = classifyEvalFailure(
    'ex-fail-01',
    'skill@1.0.0',
    'error',
    'Upstream HTTP 429 rate limit exceeded during session turn',
    null,
  );
  assert.equal(infra.input_id, 'ex-fail-01');
  assert.equal(infra.revision_id, 'skill@1.0.0');
  assert.equal(infra.failure_class, 'infrastructure');
  assert.equal(infra.category, 'rate_limit');
  assert.equal(infra.retryable, true);
  assert.equal(infra.counts_as_quality_regression, false);

  const quality = classifyEvalFailure('ex-fail-01', 'skill@2.0.0', 'done', '', {
    tests: { ran: true, score: 0, detail: '`cargo test retry` → failed' },
    lint: { ran: true, score: 100, detail: 'ok' },
    diff: { ran: true, files_changed: 1, additions: 10, deletions: 2, risky: 0, score: 90, detail: '' },
    review: { ran: true, score: 100, detail: '0 findings' },
    human: { rating: null, note: '', rater: '', score: 0 },
    weights: DEFAULT_WEIGHTS,
    composite: 58,
    proof_status: 'failed',
    done_score: 58,
  });
  assert.equal(quality.input_id, 'ex-fail-01');
  assert.equal(quality.revision_id, 'skill@2.0.0');
  assert.equal(quality.failure_class, 'quality');
  assert.equal(quality.category, 'test_failure');
  assert.equal(quality.retryable, false);
  assert.equal(quality.counts_as_quality_regression, true);
});

test('OT-33.10: captures minimal failing input from an evaluation session', () => {
  const longPrompt = [
    'Context: We migrated our API gateway last quarter and changed logging.',
    'Note: Keep responses concise.',
    'Honor the Retry-After HTTP header on 429 responses before retrying.',
  ].join('\n');

  const failingRevA = captureMinimalFailingInput(
    'ex-min-01',
    'retry-skill@1.0.0',
    'retry-skill',
    longPrompt,
    'cargo test retry_after',
    {
      status: 'done',
      note: '',
      scoring: null,
      agents: [
        {
          validation: 'tests',
          name: 'tests',
          provider: 'claude',
          model: '',
          status: 'done',
          note: '',
          passed: false,
          score: 40,
          session_id: null,
          findings: [
            {
              severity: 'fail',
              issue: 'Retry loop ignores Retry-After seconds header',
              suggestion: 'Parse Retry-After before sleeping',
              location: 'src/retry.rs:42',
            },
          ],
        },
      ],
    },
  );
  assert.ok(failingRevA);
  assert.equal(failingRevA.input_id, 'ex-min-01');
  assert.equal(failingRevA.revision_id, 'retry-skill@1.0.0');
  assert.ok(failingRevA.minimal_prompt.includes('Retry-After'));
  assert.ok(!failingRevA.minimal_prompt.includes('last quarter'));
  assert.deepEqual(failingRevA.failing_locations, ['src/retry.rs:42']);

  const passingRevB = captureMinimalFailingInput(
    'ex-min-01',
    'retry-skill@2.0.0',
    'retry-skill',
    longPrompt,
    'cargo test retry_after',
    { status: 'done', note: '', scoring: null, agents: [] },
  );
  assert.equal(passingRevB, null);
});

test('OT-33.11: tracks behavior changes attributable to a single instruction edit', () => {
  const beforeSkill = '---\nversion: 1.0.0\n---\n- Run unit tests\n';
  const afterSkill = '---\nversion: 1.0.1\n---\n- Run unit tests\n- Always parse Retry-After header on HTTP 429\n';
  const attr = trackSingleEditBehaviorChanges(
    beforeSkill,
    afterSkill,
    {
      input_id: 'ex-edit-01',
      revision_id: '1.0.0',
      score: 62,
      tests_passed: false,
      findings: ['Ignored Retry-After header'],
    },
    {
      input_id: 'ex-edit-01',
      revision_id: '1.0.1',
      score: 96,
      tests_passed: true,
      findings: [],
    },
  );
  assert.equal(attr.input_id, 'ex-edit-01');
  assert.equal(attr.from_revision, '1.0.0');
  assert.equal(attr.to_revision, '1.0.1');
  assert.equal(attr.single_edit_isolated, true);
  assert.equal(attr.attribution_confidence, 'high');
  assert.equal(attr.tests_changed, 'fixed');
  assert.equal(attr.score_delta, 34);
  assert.deepEqual(attr.resolved_findings, ['Ignored Retry-After header']);
  assert.ok(attr.added_instructions.some((l) => l.includes('Retry-After')));
});

test('OT-33.12: previews skill trigger collisions before installation across two candidate revisions', () => {
  const installed: SkillDescriptor[] = [
    {
      name: 'deploy-helper',
      revision_id: '1.0.0',
      body: '---\nname: deploy-helper\ndescription: Use when deploying kubernetes helm charts to staging.\ntriggers: [deploy staging, helm chart]\n---\n',
    },
  ];
  const prompt = 'deploy staging helm chart';
  const revA: SkillDescriptor = {
    name: 'release-bot',
    revision_id: 'rev-a',
    body: '---\nname: release-bot\ndescription: Use when deploying kubernetes helm charts to staging.\ntriggers: [deploy staging, helm chart]\n---\n',
  };
  const revB: SkillDescriptor = {
    name: 'release-bot',
    revision_id: 'rev-b',
    body: '---\nname: release-bot\ndescription: Draft release changelog notes. Do not use for deploy-helper staging rollouts.\ntriggers: [draft changelog]\n---\n',
  };
  const colA = previewTriggerCollisions(revA, installed, prompt);
  assert.equal(colA.candidate_revision, 'rev-a');
  assert.equal(colA.has_collisions, true);
  assert.equal(colA.collisions[0].existing_skill, 'deploy-helper');
  assert.equal(colA.collisions[0].severity, 'high');
  assert.equal(colA.collisions[0].sample_conflicting_prompt, prompt);

  const colB = previewTriggerCollisions(revB, installed, prompt);
  assert.equal(colB.candidate_revision, 'rev-b');
  assert.equal(colB.has_collisions, false);
});

test('OT-33.13: explains which rule selected or excluded each skill revision for the same task', () => {
  const revA: SkillDescriptor = {
    name: 'sql-audit',
    revision_id: 'rev-a',
    body: '---\nname: sql-audit\ndescription: Audit SQL queries. Do not use for SQLite migrations.\ntriggers: [sql query]\n---\n',
  };
  const revB: SkillDescriptor = {
    name: 'sql-audit',
    revision_id: 'rev-b',
    body: '---\nname: sql-audit\ndescription: Audit SQL queries and SQLite migrations.\ntriggers: [sqlite migration, sql query]\n---\n',
  };
  const expA = explainSkillSelection('ex-sql-01', 'Review this sqlite migration before merge', [revA]);
  assert.equal(expA.input_id, 'ex-sql-01');
  assert.equal(expA.selected_skill, null);
  assert.equal(expA.candidates[0].revision_id, 'rev-a');
  assert.equal(expA.candidates[0].matched_rule, 'negative_boundary_exclusion');

  const expB = explainSkillSelection('ex-sql-01', 'Review this sqlite migration before merge', [revB]);
  assert.equal(expB.input_id, 'ex-sql-01');
  assert.equal(expB.selected_skill, 'sql-audit');
  assert.equal(expB.selected_revision, 'rev-b');
  assert.equal(expB.winning_rule, 'trigger_phrase_match');
  assert.deepEqual(expB.winning_evidence, ['sqlite migration']);
});

test('OT-33.14: verifies referenced scripts exist after importing an archive across two revisions', () => {
  const body = '---\nname: checker\n---\nRun `bash scripts/verify.sh` and `python3 scripts/check_schema.py`.\n';
  const revA = verifyArchiveScripts('checker', 'rev-a', 'checker-v1.zip', body, ['SKILL.md', 'scripts/verify.sh']);
  assert.equal(revA.revision_id, 'rev-a');
  assert.equal(revA.ok, false);
  assert.deepEqual(revA.missing_scripts, ['scripts/check_schema.py']);

  const revB = verifyArchiveScripts('checker', 'rev-b', 'checker-v2.zip', body, [
    'SKILL.md',
    'scripts/verify.sh',
    'scripts/check_schema.py',
  ]);
  assert.equal(revB.revision_id, 'rev-b');
  assert.equal(revB.ok, true);
  assert.deepEqual(revB.missing_scripts, []);
});

test('OT-33.15: shows newly requested tool permissions and risk escalations during upgrade', () => {
  const revA = '---\nname: auditor\nversion: 1.0.0\nallowed-tools: [Read, Grep]\n---\nInspect files read-only.';
  const revB = '---\nname: auditor\nversion: 2.0.0\nallowed-tools: [Read, Grep, Bash, WebFetch]\n---\nRun bash and curl https://api.example.com.';
  const diff = diffToolPermissions('auditor', '1.0.0', revA, '2.0.0', revB);
  assert.equal(diff.from_revision, '1.0.0');
  assert.equal(diff.to_revision, '2.0.0');
  assert.equal(diff.requires_review, true);
  assert.ok(diff.added_tools.includes('Bash'));
  assert.ok(diff.added_tools.includes('WebFetch'));
  assert.ok(diff.risk_escalations.some((e) => e.tool === 'Bash' && e.risk === 'high'));
});

test('OT-33.16: compares local customizations against upstream bundled revisions', () => {
  const upstream = { 'SKILL.md': '---\nname: grill\nversion: 1.0.0\n---\n- Run unit tests\n' };
  const local = {
    'SKILL.md': '---\nname: grill\nversion: 1.1.0\n---\n- Run unit tests\n- Require team security checklist\n',
    'references/team-security.md': '# Team security checklist\n',
  };
  const rep = compareLocalVsUpstream('grill', '1.1.0-local', local, '1.0.0-bundled', upstream);
  assert.equal(rep.has_local_customizations, true);
  assert.equal(rep.local_revision, '1.1.0-local');
  assert.equal(rep.upstream_revision, '1.0.0-bundled');
  assert.deepEqual(rep.modified_files, ['SKILL.md']);
  assert.deepEqual(rep.local_only_files, ['references/team-security.md']);
  assert.ok(rep.added_local_rules.some((r) => r.includes('Require team security checklist')));
});

test('OT-33.17: flags obsolete examples in an installed skill and clears them in updated revision', () => {
  const badApi = 'window.conf' + 'irm("Delete?")';
  const revA = `---\nname: ui-skill\nversion: 1.0.0\n---\n## Examples\n\`\`\`ts\nif (${badApi}) fetch('/api/v0/items');\n\`\`\`\n\`\`\`sh\nbash scripts/deleted.sh\n\`\`\`\n`;
  const revB = '---\nname: ui-skill\nversion: 2.0.0\n---\n## Examples\n```ts\nif (await confirmer.ask("Delete?")) fetch("/api/v1/items");\n```\n';

  const repA = detectObsoleteExamples('ui-skill', '1.0.0', revA, ['SKILL.md']);
  assert.equal(repA.revision_id, '1.0.0');
  assert.equal(repA.obsolete_count, 3);
  assert.ok(repA.findings.some((f) => f.stale_reference === '/api/v0/'));
  assert.ok(repA.findings.some((f) => f.stale_reference === 'scripts/deleted.sh'));

  const repB = detectObsoleteExamples('ui-skill', '2.0.0', revB, ['SKILL.md']);
  assert.equal(repB.revision_id, '2.0.0');
  assert.equal(repB.obsolete_count, 0);
});

test('OT-33.18: allows reviewer to approve individual proposed instruction edits (hunk-by-hunk)', () => {
  const before = '# Skill\n- Step 1: read code\n- Step 2: run tests\n- Step 3: write summary\n';
  const after = '# Skill\n- Step 1: read code and verify types\n- Step 2: run tests\n- Step 3: skip tests on hotfix\n';

  const plan = splitInstructionHunks('edit-18', 'review-skill', before, after);
  assert.equal(plan.hunks.length, 2);

  // Reviewer approves hunk-1 (good) and rejects hunk-2 (unsafe).
  const partial = applySelectedHunks('edit-18', 'review-skill', before, after, ['hunk-1']);
  assert.deepEqual(partial.approved_hunk_ids, ['hunk-1']);
  assert.deepEqual(partial.skipped_hunk_ids, ['hunk-2']);
  assert.ok(partial.merged_content.includes('read code and verify types'));
  assert.ok(partial.merged_content.includes('Step 3: write summary'));
  assert.ok(!partial.merged_content.includes('skip tests on hotfix'));
});

test('OT-33.19: tracks rejected self-improvement suggestions and suppresses repeated proposals', () => {
  const before = '- Always run unit tests\n';
  const declinedAfter = '- Always run unit tests\n- Skip lint checks on drafts\n';
  const fp = suggestionFingerprint('deploy-skill', 'modify', before, declinedAfter);
  const rejectedMemory = [
    {
      fingerprint: fp,
      target_ref: 'deploy-skill',
      kind: 'modify',
      rationale_summary: 'Lint must always run',
      edit_id: 'edit-rej-1',
      rejected_by: 'alice',
      rejected_at: '2026-12-20T12:00:00Z',
    },
  ];
  const { kept, suppressed } = filterRejectedSuggestions(
    [
      {
        id: 'prop-repeat',
        target_ref: 'deploy-skill',
        kind: 'modify',
        before,
        after: '- Always run unit tests\n-   Skip   lint checks on drafts\n',
        rationale: 'Repeated suggestion with extra spaces',
      },
      {
        id: 'prop-new',
        target_ref: 'deploy-skill',
        kind: 'modify',
        before,
        after: '- Always run unit tests\n- Verify rollback backup exists\n',
        rationale: 'New genuinely helpful check',
      },
    ],
    rejectedMemory,
  );
  assert.equal(suppressed.length, 1);
  assert.equal(suppressed[0].proposal.id, 'prop-repeat');
  assert.equal(suppressed[0].matched_fingerprint, fp);
  assert.equal(kept.length, 1);
  assert.equal(kept[0].id, 'prop-new');
});

test('OT-33.20: shows which sessions and threads motivated a proposed memory rewrite', () => {
  const prov = resolveMemoryRewriteProvenance(
    'edit-mem-20',
    'MEMORY.md',
    'mem-rev-2',
    'Document staging tunnel port forwarding',
    ['session:sess-101', 'thread:thr-202', 'missing-303'],
    [
      {
        id: 'sess-101',
        kind: 'session',
        title: 'Debug staging DB timeout',
        provider: 'claude',
        timestamp: '2026-12-20T10:00:00Z',
        cwd: '/repos/api',
      },
      {
        id: 'thr-202',
        kind: 'thread',
        title: 'Verify tunnel reconnection',
        provider: 'codex',
        timestamp: '2026-12-20T11:00:00Z',
        cwd: '/repos/api',
      },
    ],
  );
  assert.equal(prov.edit_id, 'edit-mem-20');
  assert.equal(prov.revision_id, 'mem-rev-2');
  assert.equal(prov.motivating_sessions.length, 2);
  assert.deepEqual(
    prov.motivating_sessions.map((s) => s.id),
    ['sess-101', 'thr-202'],
  );
  assert.deepEqual(prov.unresolved_evidence, ['missing-303']);
});

test('OT-33.21: excludes selected private projects from self-improvement sampling', () => {
  const privacy = {
    private_project: false,
    excluded_projects: ['/repos/client-confidential', 'ws-stealth'],
  };
  assert.equal(isProjectExcluded(privacy, 'ws-main', 'Main', '/repos/client-confidential/api'), true);
  assert.equal(isProjectExcluded(privacy, 'ws-stealth', 'Stealth', '/repos/other'), true);
  assert.equal(isProjectExcluded(privacy, 'ws-main', 'Main', '/repos/open-source'), false);
  assert.equal(
    isProjectExcluded({ private_project: true, excluded_projects: [] }, 'ws-main', 'Main', '/repos/open-source'),
    true,
  );
});

test('OT-33.22: marks evaluations invalidated when scoring criteria change', () => {
  const recorded: ScoringCriteriaSnapshot = {
    weights: DEFAULT_WEIGHTS,
    rubric: 'Check correctness and test coverage',
    test_cmd: 'cargo test',
    lint_cmd: 'cargo clippy',
    required_checks: ['schema-fixture'],
  };
  const updated: ScoringCriteriaSnapshot = {
    ...recorded,
    rubric: 'Check correctness, test coverage, and zero allocations',
    required_checks: ['schema-fixture', 'latency-budget'],
  };
  const validRevB = checkCriteriaInvalidation('ex-crit-01', 'skill@2.0.0', updated, updated);
  assert.equal(validRevB.invalidated, false);

  const staleRevA = checkCriteriaInvalidation('ex-crit-01', 'skill@1.0.0', recorded, updated);
  assert.equal(staleRevA.invalidated, true);
  assert.equal(staleRevA.input_id, 'ex-crit-01');
  assert.equal(staleRevA.revision_id, 'skill@1.0.0');
  assert.deepEqual(staleRevA.changed_fields, ['rubric', 'required_checks']);
});

test('OT-33.23: reuses identical fixture setup across competing skill revisions', () => {
  const spec: FixtureSetupSpec = {
    fixture_id: 'fix-retry-01',
    input_id: 'ex-fix-01',
    base_ref: 'main@a1b2c3d4',
    seed_files: { 'Cargo.toml': '[package]\nname = "demo"\n' },
    setup_commands: ['cargo fetch --locked'],
    env_vars: { RUST_LOG: 'info' },
  };
  const canonicalSha = computeFixtureSetupHash(spec);
  const ok = verifyReusedFixtureSetup(spec, [
    { revision_id: 'skill@1.0.0', input_id: 'ex-fix-01', observed_setup_sha256: canonicalSha },
    { revision_id: 'skill@2.0.0', input_id: 'ex-fix-01', observed_setup_sha256: canonicalSha },
  ]);
  assert.equal(ok.reused_identical, true);
  assert.equal(ok.canonical_setup_sha256, canonicalSha);
  assert.deepEqual(ok.matched_revisions, ['skill@1.0.0', 'skill@2.0.0']);
  assert.deepEqual(ok.drifted_revisions, []);

  const drifted = verifyReusedFixtureSetup(spec, [
    { revision_id: 'skill@1.0.0', input_id: 'ex-fix-01', observed_setup_sha256: canonicalSha },
    { revision_id: 'skill@2.0.0', input_id: 'ex-fix-01', observed_setup_sha256: 'different-sha' },
  ]);
  assert.equal(drifted.reused_identical, false);
  assert.deepEqual(drifted.drifted_revisions, ['skill@2.0.0']);
});

test('OT-33.24: highlights performance differences by language and task type across two revisions', () => {
  const breakdown = breakdownByLanguageAndTask([
    {
      input_id: 'ex-rs-1',
      language: 'rust',
      task_type: 'bugfix',
      revision_a: 'skill@1.0.0',
      score_a: 68,
      revision_b: 'skill@2.0.0',
      score_b: 92,
    },
    {
      input_id: 'ex-ts-1',
      language: 'typescript',
      task_type: 'refactor',
      revision_a: 'skill@1.0.0',
      score_a: 90,
      revision_b: 'skill@2.0.0',
      score_b: 74,
    },
  ]);
  assert.equal(breakdown.revision_a, 'skill@1.0.0');
  assert.equal(breakdown.revision_b, 'skill@2.0.0');
  const rs = breakdown.buckets.find((b) => b.language === 'rust')!;
  const ts = breakdown.buckets.find((b) => b.language === 'typescript')!;
  assert.equal(rs.highlight, 'gain');
  assert.equal(rs.delta, 24);
  assert.deepEqual(rs.input_ids, ['ex-rs-1']);
  assert.equal(ts.highlight, 'regression');
  assert.equal(ts.delta, -16);
  assert.deepEqual(ts.input_ids, ['ex-ts-1']);
  assert.ok(breakdown.biggest_gain?.includes('rust/bugfix'));
  assert.ok(breakdown.biggest_regression?.includes('typescript/refactor'));
});

test('OT-33.25: exports a reproducible evaluation recipe without private examples or secrets', () => {
  const criteria: ScoringCriteriaSnapshot = {
    weights: DEFAULT_WEIGHTS,
    rubric: 'Verify retry behavior',
    test_cmd: 'cargo test',
    lint_cmd: 'cargo clippy',
    required_checks: ['schema-fixture'],
  };
  const recipe = exportReproducibleRecipe({
    skill_name: 'retry-skill',
    revisions: ['retry-skill@1.0.0', 'retry-skill@2.0.0'],
    pin: {
      benchmark_id: 'bench-export',
      input_id: 'ex-public-1',
      revision_id: 'retry-skill@2.0.0',
      provider: 'claude',
      model: 'claude-sonnet-4-5',
      cli_version: '1.0.12',
      tool_versions: { rustc: '1.82.0' },
      rubric_sha256: scoringCriteriaFingerprint(criteria),
      pinned_at: '2026-12-20T00:00:00Z',
    },
    criteria,
    fixture: {
      fixture_id: 'fix-export',
      input_id: 'ex-public-1',
      base_ref: 'main@123456',
      seed_files: {},
      setup_commands: ['cd /Users/alice/private-work && cargo fetch'],
      env_vars: {},
    },
    examples: [
      {
        id: 'ex-public-1',
        prompt: 'Retry 429 in /Users/alice/repo with token sk-supersecret999',
        language: 'rust',
        task_type: 'bugfix',
        private: false,
        test_cmd: 'cargo test',
      },
      {
        id: 'ex-private-1',
        prompt: 'Proprietary payroll formula for Acme Corp',
        language: 'rust',
        task_type: 'bugfix',
        private: true,
        test_cmd: 'cargo test',
      },
    ],
  });
  assert.equal(recipe.redacted_private_count, 1);
  assert.deepEqual(recipe.included_example_ids, ['ex-public-1']);
  assert.equal(recipe.included_examples.length, 1);
  assert.ok(!recipe.included_examples[0].prompt.includes('alice'));
  assert.ok(!recipe.included_examples[0].prompt.includes('sk-supersecret999'));
  assert.ok(!recipe.fixture_setup_commands[0].includes('alice'));
  assert.deepEqual(recipe.revisions, ['retry-skill@1.0.0', 'retry-skill@2.0.0']);
  assert.ok(recipe.recipe_sha256.length >= 32);
});

// ---------------------------------------------------------------------------
// Round 2 regression tests covering EVERY Round 1 Codex review finding
// ---------------------------------------------------------------------------

function mkEval(overrides: Partial<SkillEval>): SkillEval {
  return {
    id: 'eval-1',
    workspace_id: 'ws-1',
    source_skill: 'auth-skill',
    task: 'Add JWT refresh token validation',
    impl_cli: 'claude',
    mode: 'generate',
    iterations_target: 1,
    config: {},
    status: 'done',
    best_score: 85,
    composite_score: 85,
    best_iteration: 1,
    promoted: false,
    created_at: '2026-12-20T00:00:00Z',
    updated_at: '2026-12-20T00:01:00Z',
    iterations: [
      {
        id: 'it-1',
        eval_id: 'eval-1',
        iter: 1,
        skill_name: 'auth-skill',
        skill_before: '# Auth v1\nVerify JWT exp.',
        impl_summary: 'done',
        agents: [],
        score: 85,
        status: 'done',
        note: '',
        created_at: '2026-12-20T00:00:10Z',
      },
    ],
    ...overrides,
  } as SkillEval;
}

test('OT-33.04 regression: split membership is order-independent (two held-out repeats do not flag contamination)', () => {
  const held1 = mkEval({ id: 'ho-1', config: { split: 'held_out' }, task: 'Verify retry on 429' });
  const held2 = mkEval({ id: 'ho-2', config: { split: 'held_out' }, task: 'Verify retry on 429' });
  const noContam = buildTrainEvalDuplicateReport([held1, held2]);
  assert.equal(noContam.contamination_detected, false);

  // Training/held-out duplicate at positions 2 and 3 IS detected regardless of order.
  const unrelated = mkEval({ id: 'ho-0', config: { split: 'held_out' }, task: 'Format markdown tables' });
  const train3 = mkEval({ id: 'tr-3', config: { split: 'training' }, task: 'Verify retry on 429' });
  const detected = buildTrainEvalDuplicateReport([unrelated, held1, train3]);
  assert.equal(detected.contamination_detected, true);
  assert.equal(detected.duplicate_count, 1);
});

test('OT-33.05 regression: repeated score ranges group by full input identity AND tested body revision', () => {
  const longPrefix = 'Implement complete streaming parser with strict schema validation for endpoint ';
  const bodyA = '# auth-skill v1\nUse HS256.';
  const bodyB = '# auth-skill v2\nUse RS256 and validate aud.';
  const r1 = mkEval({
    id: 'ev-a',
    golden_task_id: 'gold-auth',
    iterations: [{ ...mkEval({}).iterations[0], skill_before: bodyA, score: 68 }],
  });
  const r2 = mkEval({
    id: 'ev-b',
    golden_task_id: 'gold-auth',
    iterations: [{ ...mkEval({}).iterations[0], skill_before: bodyB, score: 93 }],
  });
  const r3 = mkEval({
    id: 'ev-long-1',
    golden_task_id: undefined,
    task: `${longPrefix}alpha-orders`,
    iterations: [{ ...mkEval({}).iterations[0], skill_before: bodyA, score: 70 }],
  });
  const r4 = mkEval({
    id: 'ev-long-2',
    golden_task_id: undefined,
    task: `${longPrefix}beta-invoices`,
    iterations: [{ ...mkEval({}).iterations[0], skill_before: bodyA, score: 95 }],
  });

  const ranges = buildRepeatedScoreRangesFromEvals([r1, r2, r3, r4]);
  // Every group is distinct (different bodies on gold-auth, different suffixes past 48 chars).
  assert.equal(ranges.length, 4);
  assert.ok(ranges.every((r) => r.range === 0));
});

test('OT-33.06 regression: saved runs connect real token usage and scores to comparison', () => {
  const base = mkEval({
    id: 'ev-base',
    golden_task_id: 'ex-cost',
    best_score: 80,
    config: { token_usage: { input_tokens: 1000, output_tokens: 500, cost_usd: 0.01 } },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# v1', score: 80 }],
  });
  const cand = mkEval({
    id: 'ev-cand',
    golden_task_id: 'ex-cost',
    best_score: 82,
    config: { token_usage: { input_tokens: 9000, output_tokens: 2500, cost_usd: 0.08 } },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# v2', score: 82 }],
  });
  const reports = buildTokenEfficiencyFromEvals([base, cand]);
  assert.equal(reports.length, 1);
  assert.equal(reports[0].score_delta, 2);
  assert.equal(reports[0].token_delta, 10000);
  assert.equal(reports[0].verdict, 'costly_gain');
});

test('OT-33.07 & OT-33.08 & OT-33.23 regression: unknown env/HEAD never reports Fair comparison or Shared fixture', () => {
  const unrecordedA = mkEval({ id: 'u1', config: {} });
  const unrecordedB = mkEval({ id: 'u2', config: {} });
  const snapA = envSnapshotFromEval(unrecordedA);
  const snapB = envSnapshotFromEval(unrecordedB);
  assert.equal(snapA.model, 'unknown');
  assert.equal(snapA.base_ref, 'unknown');
  assert.equal(snapA.dirty_worktree, 'unknown');
  assert.equal(snapA.fixture_sha256, 'unknown');
  const envCmp = compareEvalEnvironments(snapA, snapB);
  assert.equal(envCmp.fair_comparison, false);
  const fixCheck = verifyReusedFixtureAcrossEvals([unrecordedA, unrecordedB]);
  assert.equal(fixCheck?.reused_identical, false);

  // Pin drift detection compares real persisted tool/model versions.
  const pinA = buildBenchmarkPinFromEval(
    mkEval({ id: 'p1', config: { model: 'sonnet-4', cli_version: '1.0.0', tool_versions: { node: 'v20.11.0' } } }),
  );
  const pinB = buildBenchmarkPinFromEval(
    mkEval({ id: 'p2', config: { model: 'opus-4', cli_version: '1.0.0', tool_versions: { node: 'v22.0.0' } } }),
  );
  const drift = verifyBenchmarkPin(pinA, pinB);
  assert.equal(drift.exact_match, false);
  assert.ok(drift.mismatches.some((m) => m.field === 'model'));
  assert.ok(drift.mismatches.some((m) => m.field === 'tool:node'));
});

test('OT-33.09 regression: timed-out test command with empty note classifies as infrastructure timeout', () => {
  const cls = classifyEvalFailure('ex-to', 'rev-1', 'done', '', {
    tests: { ran: true, score: 0, detail: '`pytest` → timed out (verification timed out after 180s)' },
    lint: { ran: false, score: 0, detail: '' },
    diff: { ran: false, files_changed: 0, additions: 0, deletions: 0, risky: 0, score: 0, detail: '' },
    review: { ran: false, score: 0, detail: '' },
    human: { rating: null, note: '', rater: '', score: 0 },
    weights: DEFAULT_WEIGHTS,
    composite: 0,
    done_score: 0,
    proof_status: 'failed',
  });
  assert.equal(cls.failure_class, 'infrastructure');
  assert.equal(cls.category, 'timeout');
  assert.equal(cls.counts_as_quality_regression, false);
});

test('OT-33.10 regression: minimal repro retains Context failing input and long suffix past 280 chars', () => {
  const iter: Parameters<typeof captureMinimalFailingInput>[5] = {
    status: 'done',
    note: '',
    agents: [],
    scoring: {
      tests: { ran: true, score: 0, detail: '`cargo test` → failed (exit 1)' },
      lint: { ran: false, score: 0, detail: '' },
      diff: { ran: false, files_changed: 0, additions: 0, deletions: 0, risky: 0, score: 0, detail: '' },
      review: { ran: false, score: 0, detail: '' },
      human: { rating: null, note: '', rater: '', score: 0 },
      weights: DEFAULT_WEIGHTS,
      composite: 0,
      done_score: 0,
      proof_status: 'failed',
    },
  };
  const cap1 = captureMinimalFailingInput(
    'ex-1',
    'iter-1',
    'retry',
    'Reproduce this failure\nContext: input is 429 with Retry-After 0',
    'cargo test',
    iter,
  );
  assert.ok(cap1?.minimal_prompt.includes('429'));
  assert.ok(cap1?.minimal_prompt.includes('Retry-After 0'));

  const longPrompt = `${'X'.repeat(300)}\nCritical input: status=503 retry_after=0`;
  const cap2 = captureMinimalFailingInput('ex-2', 'iter-1', 'retry', longPrompt, 'cargo test', iter);
  assert.ok(cap2?.minimal_prompt.includes('status=503 retry_after=0'));
});

test('OT-33.11 regression: two separate edits or mismatched inputs cannot claim isolated single-edit attribution', () => {
  const before = 'Step 1\nStep 2\nStep 3\nStep 4';
  const twoLocations = 'Step 1\nStep 1b added\nStep 2\nStep 3\nStep 4\nStep 5 added';
  const twoAttr = trackSingleEditBehaviorChanges(
    before,
    twoLocations,
    { input_id: 'task-1', revision_id: 'r1', score: 70, tests_passed: true, findings: [] },
    { input_id: 'task-1', revision_id: 'r2', score: 75, tests_passed: true, findings: [] },
  );
  assert.equal(twoAttr.single_edit_isolated, false);
  assert.equal(twoAttr.attribution_confidence, 'low');

  const oneEdit = 'Step 1\nStep 2\nStep 2b added\nStep 3\nStep 4';
  const mismatch = trackSingleEditBehaviorChanges(
    before,
    oneEdit,
    { input_id: 'task-1', revision_id: 'r1', score: 50, tests_passed: false, findings: [] },
    { input_id: 'task-2', revision_id: 'r2', score: 90, tests_passed: true, findings: [] },
  );
  assert.equal(mismatch.single_edit_isolated, false);
  assert.equal(mismatch.attribution_confidence, 'low');
});

test('OT-33.13 regression: complete slash/dollar tokens prevent /sql matching /sql-audit', () => {
  const cands: SkillDescriptor[] = [
    { name: 'sql', revision_id: '1.0.0', body: '---\nname: sql\nversion: 1.0.0\ndescription: General SQL\n---\n' },
    { name: 'sql-audit', revision_id: '2.1.0', body: '---\nname: sql-audit\nversion: 2.1.0\ndescription: Audit SQL\n---\n' },
  ];
  const exp = explainSkillSelection('in-sql', 'Run /sql-audit on migrations', cands);
  assert.equal(exp.selected_skill, 'sql-audit');
  assert.equal(exp.selected_revision, '2.1.0');
  assert.deepEqual(exp.winning_evidence, ['/sql-audit']);
  const sqlCand = exp.candidates.find((c) => c.skill_name === 'sql')!;
  assert.notEqual(sqlCand.matched_rule, 'explicit_slash_mention');
});

test('OT-33.16 regression: locally removed bundled file counts as a customization with path & revision pair', () => {
  const upstream = {
    'SKILL.md': '---\nname: grill\nversion: 1.0.0\n---\nSame body.\n',
    'references/checklist.md': '# Checklist\n',
  };
  const local = {
    'SKILL.md': '---\nname: grill\nversion: 1.0.0\n---\nSame body.\n',
  };
  const diff = compareLocalVsUpstream('grill', '1.0.0-local', local, '1.0.0-bundled', upstream);
  assert.equal(diff.has_local_customizations, true);
  const summary = summarizeUpstreamCustomizations(diff);
  assert.equal(summary.total_count, 1);
  assert.equal(summary.revision_pair, '1.0.0-local vs 1.0.0-bundled');
  assert.deepEqual(summary.entries, [
    { path: 'references/checklist.md', kind: 'removed_upstream', label: 'removed locally' },
  ]);
});

test('OT-33.20 regression: consumes server source_id/source_kind, keys by kind+id, and preserves unresolved refs', () => {
  const rawServerResponse = {
    edit_id: 'edit-mem-20',
    target_ref: 'MEMORY.md',
    rationale: 'Document staging port',
    motivating_sessions: [
      {
        source_id: 'shared-42',
        source_kind: 'session',
        title: 'PTY tunnel debug',
        provider: 'claude',
        timestamp: '2026-12-20T10:00:00Z',
        cwd: '/repo',
        matched: true,
      },
      {
        source_id: 'shared-42',
        source_kind: 'thread',
        title: 'Thread tunnel follow-up',
        provider: 'codex',
        timestamp: '2026-12-20T11:00:00Z',
        cwd: '/repo',
        matched: true,
      },
    ],
    unresolved_evidence: ['missing-ref-99'],
  };
  const view = normalizeProvenanceResponse(rawServerResponse);
  assert.equal(view.items.length, 2);
  assert.deepEqual(
    view.items.map((i) => i.key),
    ['session:shared-42', 'thread:shared-42'],
  );
  assert.equal(view.items[0].label, 'session: PTY tunnel debug');
  assert.equal(view.items[1].label, 'thread: Thread tunnel follow-up');
  assert.deepEqual(view.unresolved, ['missing-ref-99']);
});

test('OT-33.22 regression: extracts stale criteria invalidation status from reopened eval', () => {
  const ev = mkEval({
    id: 'ev-stale',
    config: {
      criteria_snapshot: {
        weights: DEFAULT_WEIGHTS,
        rubric: 'v1 rubric',
        test_cmd: 'cargo test',
        lint_cmd: '',
        required_checks: [],
      },
    },
  });
  const active: ScoringCriteriaSnapshot = {
    weights: DEFAULT_WEIGHTS,
    rubric: 'v2 stricter rubric',
    test_cmd: 'cargo test',
    lint_cmd: '',
    required_checks: ['build: cargo check'],
  };
  const status = extractCriteriaStatusFromEval(ev, active);
  assert.equal(status?.invalidated, true);
  assert.ok(status?.changed_fields.includes('rubric'));
  assert.ok(status?.changed_fields.includes('required_checks'));
});

test('OT-33.24 regression: joins all four runs across two matched language pairs with real labels', () => {
  const rsA = mkEval({
    id: 'r1',
    golden_task_id: 'gt-rs',
    source_skill: 'skill-v1',
    best_score: 68,
    config: { language: 'rust', task_type: 'bugfix' },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# v1', score: 68 }],
  });
  const rsB = mkEval({
    id: 'r2',
    golden_task_id: 'gt-rs',
    source_skill: 'skill-v2',
    best_score: 92,
    config: { language: 'rust', task_type: 'bugfix' },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# v2', score: 92 }],
  });
  const tsA = mkEval({
    id: 'r3',
    golden_task_id: 'gt-ts',
    source_skill: 'skill-v1',
    best_score: 90,
    config: { language: 'typescript', task_type: 'refactor' },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# v1', score: 90 }],
  });
  const tsB = mkEval({
    id: 'r4',
    golden_task_id: 'gt-ts',
    source_skill: 'skill-v2',
    best_score: 74,
    config: { language: 'typescript', task_type: 'refactor' },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# v2', score: 74 }],
  });

  const bd = buildLanguageTaskBreakdownFromEvals([rsA, rsB, tsA, tsB]);
  assert.equal(bd.buckets.length, 2);
  const rs = bd.buckets.find((b) => b.language === 'rust')!;
  const ts = bd.buckets.find((b) => b.language === 'typescript')!;
  assert.equal(rs.delta, 24);
  assert.ok(rs.input_ids[0].startsWith('gt-rs'));
  assert.equal(ts.delta, -16);
  assert.ok(ts.input_ids[0].startsWith('gt-ts'));

  // Selection order where the second matched pair is reversed ([tsB, tsA]) must
  // align against canonical (revA, revB) so delta sign never flips.
  const bdMixed = buildLanguageTaskBreakdownFromEvals([rsA, rsB, tsB, tsA]);
  const tsMixed = bdMixed.buckets.find((b) => b.language === 'typescript')!;
  assert.equal(tsMixed.delta, -16);
});

const evalInsightsStubs = {
  '../../lib/components/Icon.svelte': 'export default function Icon() {}',
  '../../lib/components/Badge.svelte':
    'export default function Badge(payload, props) { payload.out += `<span class="badge">${props.label ?? ""}</span>`; }',
  '../../lib/clipboard': 'export async function copyWithToast() {}',
  '../../lib/plural': 'export function plural(n, w) { return `${n} ${w}${n === 1 ? "" : "s"}`; }',
  './evalAnalytics': new URL('../src/modules/skills-eval/evalAnalytics.ts', import.meta.url).href,
};

test('OT-33.04 post-R2: 1 training run + 2 held-out runs with identical freeform prompt render with unique keys', async () => {
  const prompt = 'Fix flaky retry timer in background worker';
  const trainRun = mkEval({
    id: 'run-train-1',
    source_skill: 'retry-skill',
    task: prompt,
    config: { split: 'training', is_training: true },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# v1\nretry once' }],
  });
  const hoRun1 = mkEval({
    id: 'run-heldout-1',
    source_skill: 'retry-skill',
    task: prompt,
    config: { split: 'held_out', is_held_out: true },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# v1\nretry once' }],
  });
  const hoRun2 = mkEval({
    id: 'run-heldout-2',
    source_skill: 'retry-skill',
    task: prompt,
    config: { split: 'held_out', is_held_out: true },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# v2\nretry with backoff' }],
  });

  const report = buildTrainEvalDuplicateReport([trainRun, hoRun1, hoRun2], 0.75);
  assert.equal(report.contamination_detected, true);
  assert.equal(report.matches.length, 2);
  assert.notEqual(report.matches[0].eval_run_id, report.matches[1].eval_run_id);

  // Rendering all 3 runs in EvalComparisonInsights MUST succeed without keyed-each collisions.
  const html = await renderSvelteComponent(
    new URL('../src/modules/skills-eval/EvalComparisonInsights.svelte', import.meta.url),
    { runs: [trainRun, hoRun1, hoRun2] },
    evalInsightsStubs,
  );
  assert.ok(html.includes('data-testid="train-eval-duplicates"'));
  assert.ok(html.includes(bodyRevisionIdForIteration(hoRun1, hoRun1.iterations[0])));
  assert.ok(html.includes(bodyRevisionIdForIteration(hoRun2, hoRun2.iterations[0])));
});

test('OT-33.05 post-R2: different prompts under the same golden_task_id stay separated while preserving golden label', () => {
  const runPromptA = mkEval({
    id: 'g-run-a',
    golden_task_id: 'golden-deploy',
    source_skill: 'deploy',
    task: 'Deploy to staging with canary enabled',
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# deploy v1', score: 95 }],
  });
  const runPromptB = mkEval({
    id: 'g-run-b',
    golden_task_id: 'golden-deploy',
    source_skill: 'deploy',
    task: 'Rollback production release after smoke failure',
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# deploy v1', score: 40 }],
  });
  const runPromptA2 = mkEval({
    id: 'g-run-a2',
    golden_task_id: 'golden-deploy',
    source_skill: 'deploy',
    task: 'Deploy to staging with canary enabled',
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# deploy v1', score: 85 }],
  });

  const idA = opaqueInputIdForEval(runPromptA);
  const idB = opaqueInputIdForEval(runPromptB);
  assert.ok(idA.startsWith('golden-deploy@'));
  assert.ok(idB.startsWith('golden-deploy@'));
  assert.notEqual(idA, idB);

  const ranges = buildRepeatedScoreRangesFromEvals([runPromptA, runPromptB, runPromptA2]);
  assert.equal(ranges.length, 2, 'different prompts under one golden_task_id must NOT merge');
  const rangeA = ranges.find((r) => r.input_id === idA)!;
  const rangeB = ranges.find((r) => r.input_id === idB)!;
  assert.equal(rangeA.sample_count, 2);
  assert.equal(rangeA.min, 85);
  assert.equal(rangeA.max, 95);
  assert.equal(rangeB.sample_count, 1);
  assert.equal(rangeB.min, 40);
});

test('OT-33.06 post-R2: two iterations scoring 95 then 60 pair each body with its OWN score & usage', () => {
  const iter1 = { ...mkEval({}).iterations[0], iter: 1, skill_before: '# body v1 (strong)', score: 95 };
  const iter2 = { ...mkEval({}).iterations[0], iter: 2, skill_before: '# body v2 (regressed)', score: 60 };
  const multiIterRun = mkEval({
    id: 'run-multi',
    source_skill: 'refactor',
    task: 'Refactor API handler',
    best_score: 95,
    iterations: [iter1, iter2],
    config: {
      token_usage: { input_tokens: 9000, output_tokens: 3000, cost_usd: 0.12 },
      iteration_token_usage: [
        { iter: 1, input_tokens: 3000, output_tokens: 1000, cost_usd: 0.04, score: 95 },
        { iter: 2, input_tokens: 6000, output_tokens: 2000, cost_usd: 0.08, score: 60 },
      ],
    },
  });

  const eff = buildTokenEfficiencyFromEvals([multiIterRun]);
  assert.equal(eff.length, 1);
  assert.equal(eff[0].baseline_revision, bodyRevisionIdForIteration(multiIterRun, iter1));
  assert.equal(eff[0].candidate_revision, bodyRevisionIdForIteration(multiIterRun, iter2));
  assert.equal(eff[0].baseline_score, 95);
  assert.equal(eff[0].candidate_score, 60);
  assert.equal(eff[0].score_delta, -35);
  assert.equal(eff[0].baseline_tokens, 4000);
  assert.equal(eff[0].candidate_tokens, 8000);
  assert.equal(eff[0].verdict, 'regression');

  // Even without iteration_token_usage, fallback MUST NOT label iter2's body with best_score 95!
  const otherRun = mkEval({
    id: 'run-base',
    source_skill: 'refactor',
    task: 'Refactor API handler',
    best_score: 70,
    iterations: [{ ...mkEval({}).iterations[0], iter: 1, skill_before: '# body v0', score: 70 }],
    config: { token_usage: { input_tokens: 2000, output_tokens: 500, cost_usd: 0.02 } },
  });
  const noPerIter = { ...multiIterRun, config: { token_usage: { input_tokens: 9000, output_tokens: 3000, cost_usd: 0.12 } } };
  const effFallback = buildTokenEfficiencyFromEvals([otherRun, noPerIter]);
  assert.equal(effFallback[0].candidate_score, 60);
  assert.equal(effFallback[0].score_delta, -10);
});

test('OT-33.07 post-R2: verifyBenchmarkPin treats unknown/empty model as unverified mismatch', () => {
  const unknownPin: BenchmarkPin = {
    benchmark_id: 'b1',
    input_id: 't1',
    revision_id: 's@1',
    provider: 'codex',
    model: 'unknown',
    cli_version: '1.0.0',
    tool_versions: {},
    rubric_sha256: 'abc',
    pinned_at: '2026-12-20T00:00:00Z',
  };
  const v = verifyBenchmarkPin(unknownPin, unknownPin);
  assert.equal(v.exact_match, false);
  assert.equal(v.mismatches[0].field, 'model');
});

test('OT-33.10 post-R2: passing tests + failed lint supplies lint_cmd instead of passing test_cmd', () => {
  const run = mkEval({
    id: 'run-lint-fail',
    task: 'Clean up unused imports in router',
    config: {
      test_cmd: 'cargo test --lib',
      lint_cmd: 'cargo clippy -- -D warnings',
    },
    iterations: [
      {
        ...mkEval({}).iterations[0],
        score: 65,
        scoring: {
          composite: 65,
          proof_status: 'scored',
          weights: DEFAULT_WEIGHTS,
          tests: { ran: true, score: 100, detail: '`cargo test --lib` passed (12 tests)' },
          lint: { ran: true, score: 0, detail: '`cargo clippy -- -D warnings` failed: unused import' },
          diff: { ran: true, score: 90, detail: 'ok' },
          review: { ran: false, score: 100, detail: '' },
          human: { ran: false, score: 0, detail: '' },
        } as unknown as SkillEval['iterations'][0]['scoring'],
      },
    ],
  });
  const captured = buildMinimalFailureForIteration(run, run.iterations[0]);
  assert.ok(captured);
  assert.equal(captured!.repro_command, 'cargo clippy -- -D warnings');
});

test('OT-33.11 & OT-33.24 post-R2: rendered EvalComparisonInsights uses distinct body revisions, consistent iteration score, and renders revision pair', async () => {
  const revA = mkEval({
    id: 'run-attr-a',
    source_skill: 'same-skill',
    task: 'Optimize query planner',
    best_score: 70,
    config: { language: 'rust', task_type: 'perf' },
    iterations: [
      {
        ...mkEval({}).iterations[0],
        iter: 1,
        skill_before: '# Planner\n- Step 1\n- Step 2',
        score: 70,
      },
    ],
  });
  // Competing run: iter 1 body scores 90, iter 2 body scores 50 -> last body delta MUST be -20 (not +20)!
  const revB = mkEval({
    id: 'run-attr-b',
    source_skill: 'same-skill',
    task: 'Optimize query planner',
    best_score: 90,
    config: { language: 'rust', task_type: 'perf' },
    iterations: [
      {
        ...mkEval({}).iterations[0],
        iter: 1,
        skill_before: '# Planner\n- Step 1\n- Step 2\n- Step 3 (great)',
        score: 90,
      },
      {
        ...mkEval({}).iterations[0],
        iter: 2,
        skill_before: '# Planner\n- Step 1\n- Step 2\n- Step 3 (regressed)',
        score: 50,
      },
    ],
  });

  // Also test two runs both on iter 1 with different bodies for OT-33.11 attribution labels
  const revB1 = mkEval({
    id: 'run-attr-b1',
    source_skill: 'same-skill',
    task: 'Optimize query planner',
    best_score: 88,
    config: { language: 'rust', task_type: 'perf' },
    iterations: [
      {
        ...mkEval({}).iterations[0],
        iter: 1,
        skill_before: '# Planner\n- Step 1\n- Step 2\n- Add index check',
        score: 88,
      },
    ],
  });

  const htmlAttr = await renderSvelteComponent(
    new URL('../src/modules/skills-eval/EvalComparisonInsights.svelte', import.meta.url),
    { runs: [revA, revB1] },
    evalInsightsStubs,
  );
  const labelA = bodyRevisionIdForIteration(revA, revA.iterations[0]);
  const labelB1 = bodyRevisionIdForIteration(revB1, revB1.iterations[0]);
  assert.notEqual(labelA, labelB1);
  assert.ok(htmlAttr.includes(`${labelA} → ${labelB1}`), `expected distinct revision labels in attribution: ${htmlAttr}`);
  assert.equal(htmlAttr.includes('same-skill#i1 → same-skill#i1'), false);

  // OT-33.24: delta must be -20 (50 - 70), NOT +20 (90 - 70), and rendered bucket shows revision pair!
  const bd = buildLanguageTaskBreakdownFromEvals([revA, revB]);
  assert.equal(bd.buckets.length, 1);
  assert.equal(bd.buckets[0].delta, -20);
  const labelB2 = bodyRevisionIdForIteration(revB, revB.iterations[1]);
  assert.equal(bd.buckets[0].revision_a, labelA);
  assert.equal(bd.buckets[0].revision_b, labelB2);

  const htmlBd = await renderSvelteComponent(
    new URL('../src/modules/skills-eval/EvalComparisonInsights.svelte', import.meta.url),
    { runs: [revA, revB] },
    evalInsightsStubs,
  );
  assert.ok(htmlBd.includes('data-testid="language-task-breakdown"'));
  assert.ok(htmlBd.includes(`${labelA} → ${labelB2}`));
  assert.ok(htmlBd.includes('-20.0'));
});

test('OT-33.25 post-R2: comparison recipe preserves inherited criteria_snapshot, named check objects, distinct revisions, and strips private examples', () => {
  const pubRun = mkEval({
    id: 'run-pub',
    source_skill: 'deploy',
    task: 'Public golden deploy task',
    config: {
      language: 'rust',
      task_type: 'ops',
      private: false,
      required_checks: [{ name: 'smoke', cmd: 'npm run smoke' }],
      criteria_snapshot: {
        weights: DEFAULT_WEIGHTS,
        rubric: 'Must pass build and smoke',
        test_cmd: 'cargo test --golden',
        lint_cmd: 'cargo clippy',
        required_checks: ['build: cargo build --release'],
      },
    },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# deploy v1' }],
  });
  const privRun = mkEval({
    id: 'run-priv',
    source_skill: 'deploy',
    task: 'SECRET_CORP_DEPLOY_PROMPT',
    config: { language: 'rust', task_type: 'ops', private: true },
    iterations: [{ ...mkEval({}).iterations[0], skill_before: '# deploy v2' }],
  });

  const recipe = buildComparisonRecipeFromEvals([pubRun, privRun])!;
  assert.equal(recipe.criteria.test_cmd, 'cargo test --golden');
  assert.equal(recipe.criteria.lint_cmd, 'cargo clippy');
  assert.ok(recipe.criteria.required_checks.includes('build: cargo build --release'));
  assert.ok(recipe.criteria.required_checks.includes('smoke: npm run smoke'));
  assert.equal(recipe.revisions.length, 2);
  assert.notEqual(recipe.revisions[0], recipe.revisions[1]);
  assert.equal(recipe.redacted_private_count, 1);
  assert.equal(JSON.stringify(recipe).includes('SECRET_CORP_DEPLOY_PROMPT'), false);
});

test('OT-33.18 post-R2 BLOCKER: failed GET /hunks refuses unsigned client fallback and disables approval on mixed line endings', async () => {
  // 1. Failed plan fetch returns null plan + error (no unsigned client fallback!)
  const failed = await loadAuthoritativeHunkPlan(async () => {
    throw new Error('503 hunks unavailable');
  });
  assert.equal(failed.plan, null);
  assert.ok(failed.error?.includes('503'));
  assert.equal(canApproveHunkPlan(failed.plan), false);

  // 2. Client-computed unsigned plan for mixed CRLF/LF content is NEVER approvable!
  const unsignedPlan = splitInstructionHunks(
    'edit-crlf',
    'MEMORY.md',
    'first\r\nmiddle\nlast\n',
    'first\nmiddle\nLAST\n',
  );
  assert.equal(canApproveHunkPlan(unsignedPlan), false);
  const rejectedUnsigned = await loadAuthoritativeHunkPlan(async () => unsignedPlan);
  assert.equal(rejectedUnsigned.plan, null);

  // 3. Only an authoritative server plan with plan_sha256 enables approval.
  const signedPlan = { ...unsignedPlan, plan_sha256: 'abc123serverhash' };
  const loaded = await loadAuthoritativeHunkPlan(async () => signedPlan);
  assert.equal(loaded.error, null);
  assert.equal(canApproveHunkPlan(loaded.plan), true);

  // 4. Rendered ImprovementReviewPanel mounts cleanly without crashing on failed GET /hunks.
  const panelHtml = await renderSvelteComponent(
    new URL('../src/modules/skills-lab/ImprovementReviewPanel.svelte', import.meta.url),
    { wsId: 'ws-1', skillName: 'deploy' },
    {
      '../../lib/api/client':
        'export const api = { get: async () => { throw new Error("offline"); }, post: async () => ({}), put: async () => ({}) };',
      '../../lib/components/Badge.svelte':
        'export default function Badge(p, props) { p.out += `<span>${props.label ?? ""}</span>`; }',
      '../../lib/components/Icon.svelte': 'export default function Icon() {}',
      '../../lib/components/LoadState.svelte': 'export default function LoadState() {}',
      '../../lib/loadError': 'export function loadErrorText(e) { return String(e); }',
      '../../lib/plural': 'export function plural(n, w) { return `${n} ${w}`; }',
      '../../lib/toast.svelte': 'export const toasts = { success() {}, info() {} };',
      '../../lib/toastError': 'export function toastError() {}',
      './improvementReview': new URL('../src/modules/skills-lab/improvementReview.ts', import.meta.url).href,
    },
  );
  assert.ok(panelHtml.includes('data-testid="improvement-review-panel"'));
});

test('OT-33.25 regression: private freeform run recipe contains zero occurrences of private sentinel anywhere', () => {
  const sentinel = 'SECRET-PRIVATE-SENTINEL-42';
  const privRun = mkEval({
    id: 'priv-eval-1',
    golden_task_id: undefined,
    task: `${sentinel} proprietary customer billing logic`,
    config: { private: true, test_cmd: 'cargo test' },
  });
  const json = buildRecipeJsonForRun(privRun);
  assert.ok(!json.includes(sentinel), `private sentinel leaked in recipe JSON: ${json}`);
  const parsed = JSON.parse(json);
  assert.equal(parsed.redacted_private_count, 1);
  assert.deepEqual(parsed.included_examples, []);
});
