<script lang="ts">
  // Comparison diagnostics panel (OT-33.04..09, 11, 22..25):
  // environment fairness, pinned versions, shared fixture lock, criteria
  // invalidation, repeated-run score ranges, train/eval duplicates, single-edit
  // attribution, language×task breakdown, and private-safe recipe export.
  import type { SkillEval } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { plural } from '../../lib/plural';
  import {
    bodyRevisionIdForIteration,
    buildBenchmarkPinFromEval,
    buildComparisonRecipeFromEvals,
    buildLanguageTaskBreakdownFromEvals,
    buildRepeatedScoreRangesFromEvals,
    buildTokenEfficiencyFromEvals,
    buildTrainEvalDuplicateReport,
    classifyEvalFailure,
    compareEvalEnvironments,
    envSnapshotFromEval,
    extractCriteriaStatusFromEval,
    opaqueInputIdForEval,
    trackSingleEditBehaviorChanges,
    verifyBenchmarkPin,
    verifyReusedFixtureAcrossEvals,
  } from './evalAnalytics';

  interface Props {
    runs: SkillEval[];
  }
  let { runs }: Props = $props();

  const pair = $derived(runs.length >= 2 ? ([runs[0], runs[1]] as const) : null);
  const envA = $derived(pair ? envSnapshotFromEval(pair[0]) : null);
  const envB = $derived(pair ? envSnapshotFromEval(pair[1]) : null);
  const envReport = $derived(envA && envB ? compareEvalEnvironments(envA, envB) : null);
  const pinA = $derived(pair ? buildBenchmarkPinFromEval(pair[0]) : null);
  const pinB = $derived(pair ? buildBenchmarkPinFromEval(pair[1]) : null);
  const pinVerification = $derived(pinA && pinB ? verifyBenchmarkPin(pinA, pinB) : null);

  const fixtureCheck = $derived(verifyReusedFixtureAcrossEvals(runs));
  const scoreRanges = $derived(buildRepeatedScoreRangesFromEvals(runs));
  const duplicateReport = $derived(runs.length >= 2 ? buildTrainEvalDuplicateReport(runs, 0.75) : null);
  const tokenEfficiency = $derived(buildTokenEfficiencyFromEvals(runs));
  const staleCriteria = $derived(
    runs
      .map((r) => extractCriteriaStatusFromEval(r))
      .filter((s): s is NonNullable<typeof s> => s != null && s.invalidated),
  );

  const failureBreakdown = $derived.by(() =>
    runs.map((r) => {
      const last = r.iterations[r.iterations.length - 1];
      return classifyEvalFailure(
        opaqueInputIdForEval(r),
        envSnapshotFromEval(r).revision_id,
        last?.status ?? r.status,
        last?.note ?? r.error ?? '',
        last?.scoring,
      );
    }),
  );

  const editAttribution = $derived.by(() => {
    if (!pair) return null;
    const inputA = opaqueInputIdForEval(pair[0]);
    const inputB = opaqueInputIdForEval(pair[1]);
    if (inputA !== inputB) return null;
    const aIter = pair[0].iterations[pair[0].iterations.length - 1];
    const bIter = pair[1].iterations[pair[1].iterations.length - 1];
    if (!aIter || !bIter || (!aIter.skill_before && !bIter.skill_before)) return null;
    const findingsOf = (it: typeof aIter) =>
      it.agents.flatMap((a) => a.findings.map((f) => f.issue)).filter(Boolean);
    return trackSingleEditBehaviorChanges(
      aIter.skill_before,
      bIter.skill_before || bIter.skill_after || aIter.skill_before,
      {
        input_id: inputA,
        revision_id: bodyRevisionIdForIteration(pair[0], aIter),
        score: aIter.scoring?.composite ?? aIter.score,
        tests_passed: !aIter.scoring?.tests.ran || aIter.scoring.tests.score >= 100,
        findings: findingsOf(aIter),
      },
      {
        input_id: inputB,
        revision_id: bodyRevisionIdForIteration(pair[1], bIter),
        score: bIter.scoring?.composite ?? bIter.score,
        tests_passed: !bIter.scoring?.tests.ran || bIter.scoring.tests.score >= 100,
        findings: findingsOf(bIter),
      },
    );
  });

  const langBreakdown = $derived(buildLanguageTaskBreakdownFromEvals(runs));

  async function copyRecipe(): Promise<void> {
    const recipe = buildComparisonRecipeFromEvals(runs);
    if (!recipe) return;
    await copyWithToast(JSON.stringify(recipe, null, 2), 'reproducible recipe');
  }
</script>

{#if pair && envReport}
  <section class="eci card" data-testid="eval-comparison-insights">
    <div class="eci-head">
      <div>
        <h3>Comparison rigor &amp; reproducibility</h3>
        <p class="eci-sub">
          Checks environment fairness, pinned model &amp; fixture hashes, repeated score ranges, and failure separation.
        </p>
      </div>
      <button type="button" class="btn small" onclick={() => void copyRecipe()} data-testid="export-recipe-btn">
        <Icon name="copy" size={12} /> Copy public recipe
      </button>
    </div>

    <div class="eci-badges">
      <Badge
        tone={envReport.fair_comparison ? 'ok' : 'bad'}
        label={envReport.fair_comparison ? 'Fair comparison' : `${plural(envReport.blocking_count, 'blocking env difference')}`}
      />
      {#if fixtureCheck}
        <Badge
          tone={fixtureCheck.reused_identical ? 'ok' : 'warn'}
          label={fixtureCheck.reused_identical
            ? `Shared fixture ${fixtureCheck.canonical_setup_sha256.slice(0, 8)}`
            : 'Fixture setup drifted or unverified'}
        />
      {/if}
      {#if pinVerification}
        <Badge
          tone={pinVerification.exact_match ? 'ok' : 'warn'}
          label={pinVerification.exact_match
            ? `Pin matched: ${envA?.provider}/${envA?.model} · ${envA?.base_ref.slice(0, 10)}`
            : `${plural(pinVerification.mismatches.length, 'pin drift mismatch')}`}
        />
      {/if}
      {#if staleCriteria.length > 0}
        <Badge tone="warn" label={`${plural(staleCriteria.length, 'stale run')} (criteria changed)`} />
      {/if}
      {#if duplicateReport?.contamination_detected}
        <Badge tone="warn" label={`${plural(duplicateReport.duplicate_count, 'train/eval duplicate')}`} />
      {/if}
    </div>

    {#if pinVerification && !pinVerification.exact_match}
      <div class="eci-block" data-testid="pin-mismatches">
        <h4>Benchmark pin drift</h4>
        <ul class="eci-list">
          {#each pinVerification.mismatches as mm (mm.field)}
            <li>
              <span class="mono">{mm.field}</span>
              <span class="eci-dim">{mm.pinned} → {mm.observed}</span>
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if staleCriteria.length > 0}
      <div class="eci-block" data-testid="criteria-invalidations">
        <h4>Invalidated by changed scoring criteria</h4>
        <ul class="eci-list">
          {#each staleCriteria as sc (`${sc.input_id}:${sc.revision_id}`)}
            <li>
              <span class="mono">{sc.revision_id}</span>
              <span class="eci-dim">({sc.input_id})</span>
              <span>changed: {sc.changed_fields.join(', ')}</span>
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if duplicateReport?.contamination_detected}
      <div class="eci-block" data-testid="train-eval-duplicates">
        <h4>Train / held-out duplicates</h4>
        <ul class="eci-list">
          {#each duplicateReport.matches as m (`${m.training_run_id ?? m.training_id}:${m.training_revision}:${m.eval_run_id ?? m.eval_id}:${m.eval_revision}`)}
            <li>
              <span class="mono">{m.training_id} ({m.training_revision})</span>
              <span class="eci-dim">↔</span>
              <span class="mono">{m.eval_id} ({m.eval_revision})</span>
              <Badge tone="warn" label={`${(m.similarity * 100).toFixed(0)}% match`} />
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if envReport.differences.length > 0}
      <ul class="eci-list" data-testid="env-differences">
        {#each envReport.differences as d (d.field)}
          <li>
            <Badge tone={d.severity === 'blocking' ? 'bad' : 'warn'} label={d.severity} />
            <span class="mono">{d.field}</span>
            <span class="eci-dim">{d.revision_a_value || '—'} → {d.revision_b_value || '—'}</span>
            <span>{d.impact}</span>
          </li>
        {/each}
      </ul>
    {/if}

    {#if scoreRanges.length > 0}
      <div class="eci-block" data-testid="repeated-score-ranges">
        <h4>Score ranges on repeated inputs</h4>
        <ul class="eci-list">
          {#each scoreRanges as sr (`${sr.input_id}:${sr.revision_id}`)}
            <li>
              <span class="mono">{sr.input_id}</span>
              <span class="mono eci-dim">{sr.revision_id}</span>
              <span class="eci-dim">({plural(sr.sample_count, 'run')})</span>
              <span class="mono">min {sr.min.toFixed(0)} · med {sr.median.toFixed(0)} · max {sr.max.toFixed(0)} · spread {sr.range.toFixed(1)}</span>
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if tokenEfficiency.length > 0}
      <div class="eci-block" data-testid="token-cost-efficiency">
        <h4>Score improvement vs token cost</h4>
        <ul class="eci-list">
          {#each tokenEfficiency as te (`${te.input_id}:${te.baseline_revision}:${te.candidate_revision}`)}
            <li>
              <span class="mono">{te.input_id}</span>
              <span class="mono eci-dim">{te.baseline_revision} → {te.candidate_revision}</span>
              <span class="mono">Δscore {te.score_delta >= 0 ? '+' : ''}{te.score_delta.toFixed(1)} · Δtokens {te.token_delta >= 0 ? '+' : ''}{te.token_delta}</span>
              {#if te.points_per_1k_extra_tokens != null}
                <span class="mono eci-dim">({te.points_per_1k_extra_tokens.toFixed(2)} pts/1k tok)</span>
              {/if}
              <Badge
                tone={te.verdict === 'free_win' || te.verdict === 'worthwhile' ? 'ok' : te.verdict === 'regression' ? 'bad' : 'warn'}
                label={te.verdict}
              />
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if failureBreakdown.some((f) => f.failure_class !== 'none')}
      <div class="eci-block">
        <h4>Failure classification</h4>
        <ul class="eci-list">
          {#each failureBreakdown.filter((f) => f.failure_class !== 'none') as f (`${f.input_id}:${f.revision_id}`)}
            <li>
              <Badge tone={f.failure_class === 'infrastructure' ? 'warn' : 'bad'} label={f.failure_class} />
              <span class="mono">{f.revision_id}</span>
              <span>{f.category}{f.retryable ? ' (retryable)' : ''}</span>
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if editAttribution && editAttribution.single_edit_isolated}
      <div class="eci-block">
        <h4>Single-edit attribution</h4>
        <p class="eci-sub">{editAttribution.summary}</p>
      </div>
    {/if}

    {#if langBreakdown && langBreakdown.buckets.length > 0}
      <div class="eci-block" data-testid="language-task-breakdown">
        <h4>Performance by language &amp; task type</h4>
        <ul class="eci-list">
          {#each langBreakdown.buckets as b (`${b.language}:${b.task_type}:${b.revision_a}:${b.revision_b}`)}
            <li>
              <span class="mono">{b.language}/{b.task_type}</span>
              <span class="mono eci-dim">{b.revision_a} → {b.revision_b}</span>
              <span class="mono">{b.mean_a.toFixed(0)} → {b.mean_b.toFixed(0)} ({b.delta >= 0 ? '+' : ''}{b.delta.toFixed(1)})</span>
              <span class="eci-dim">[{b.input_ids.join(', ')}]</span>
              <Badge tone={b.highlight === 'gain' ? 'ok' : b.highlight === 'regression' ? 'bad' : 'neutral'} label={b.highlight} />
            </li>
          {/each}
        </ul>
      </div>
    {/if}
  </section>
{/if}

<style>
  .eci {
    margin-block-start: 16px;
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .eci-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }
  .eci h3 {
    margin: 0;
    font-size: var(--fs-m);
  }
  .eci h4 {
    margin: 0 0 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: .06em;
  }
  .eci-sub {
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .eci-badges {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .eci-block {
    border-block-start: 1px solid var(--border);
    padding-block-start: 8px;
  }
  .eci-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
  }
  .eci-list li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .eci-dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
