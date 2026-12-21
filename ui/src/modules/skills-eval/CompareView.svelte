<script lang="ts">
  // Side-by-side comparison of several runs (A/B two skills, or any N runs):
  // best score, iterations, and per-validation scores from each run's best
  // iteration. Pure client-side over already-loaded runs.
  import type { SkillEval } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { runBlindedPairApi, type BlindedPairReport } from './blindedPair';

  const InsightsLazy = lazyComponent(() => import('./EvalComparisonInsights.svelte'));

  interface Props {
    runs: SkillEval[];
  }
  let { runs }: Props = $props();

  let blindedBusy = $state(false);
  let blindedError = $state<string | null>(null);
  let blindedReport = $state<BlindedPairReport | null>(null);
  let blindedRunJudge = $state(false);

  const pairRuns = $derived(runs.length >= 2 ? ([runs[0], runs[1]] as const) : null);
  const isScoreOnlyBlinded = $derived(
    blindedReport != null &&
      blindedReport.examples.length > 0 &&
      blindedReport.examples.every((e) => !e.reversed_winner),
  );

  async function runBlindedCheck(): Promise<void> {
    if (!pairRuns || blindedBusy) return;
    const [a, b] = pairRuns;
    blindedBusy = true;
    blindedError = null;
    try {
      const aLabel = `${a.source_skill} (${a.impl_cli || 'score-only'})`;
      const bLabel = `${b.source_skill} (${b.impl_cli || 'score-only'})`;
      blindedReport = await runBlindedPairApi(a.workspace_id, {
        candidate_a: aLabel,
        candidate_b: bLabel,
        criteria: 'Compare correctness, adherence to instructions, and code quality.',
        run_judge: blindedRunJudge,
        examples: [
          {
            example_id: a.task === b.task ? 'matched-task' : 'pair-1',
            task: a.task || b.task || 'Matched comparison',
            eval_a_id: a.id,
            eval_b_id: b.id,
          },
        ],
      });
    } catch (e) {
      blindedError = loadErrorText(e);
    } finally {
      blindedBusy = false;
    }
  }

  function bestIteration(r: SkillEval) {
    if (r.best_iteration != null) {
      const m = r.iterations.find((i) => i.iter === r.best_iteration);
      if (m) return m;
    }
    const done = r.iterations.filter((i) => i.status === 'done');
    return done.length > 0 ? done[done.length - 1] : r.iterations[r.iterations.length - 1] ?? null;
  }

  // validation name -> mean score, for a run's best iteration.
  function valScores(r: SkillEval): Record<string, number> {
    const it = bestIteration(r);
    const out: Record<string, number> = {};
    if (!it) return out;
    const groups: Record<string, number[]> = {};
    for (const a of it.agents) {
      if (a.status !== 'done') continue;
      (groups[a.validation] ??= []).push(a.score);
    }
    for (const [k, arr] of Object.entries(groups)) {
      out[k] = arr.reduce((s, x) => s + x, 0) / arr.length;
    }
    return out;
  }

  const cols = $derived(runs.map((r) => ({ run: r, scores: valScores(r) })));
  const dimensions = $derived.by(() => {
    const set = new Set<string>();
    for (const c of cols) for (const k of Object.keys(c.scores)) set.add(k);
    return [...set].sort();
  });

  function scoreClass(n: number | undefined): string {
    if (n == null) return '';
    if (n >= 85) return 'good';
    if (n >= 60) return 'ok';
    return 'bad';
  }
  function best(values: (number | undefined)[]): number | null {
    let max = -Infinity;
    for (let i = 0; i < values.length; i++) {
      const v = values[i];
      if (v != null && Number.isFinite(v) && v > max) max = v;
    }
    return max === -Infinity ? null : max;
  }
</script>

<div class="cmp">
  <h2>Compare {runs.length} runs</h2>
  <p class="lede">Scores from each run’s best iteration. <Icon name="check" size={12} /> marks the top score in each row.</p>
  <div class="table-wrap">
    <table>
      <thead>
        <tr>
          <th class="rowlabel" scope="col"><span class="sr-only">Signal</span></th>
          {#each cols as c (c.run.id)}
            <th scope="col" title={c.run.task}>
              <div class="col-skill">{c.run.source_skill}</div>
              <div class="col-cli mono">{c.run.impl_cli || 'score only'}</div>
              {#if c.run.task}<div class="col-task">{c.run.task}</div>{/if}
            </th>
          {/each}
        </tr>
      </thead>
      <tbody>
        <tr class="major">
          <th class="rowlabel" scope="row">Best score</th>
          {#each cols as c (c.run.id)}
            {@const bs = c.run.best_score ?? undefined}
            {@const top = best(cols.map((x) => x.run.best_score ?? undefined))}
            <td>
              {#if bs != null}
                <span class="score {scoreClass(bs)}" class:winner={top != null && bs === top} title={top != null && bs === top ? 'Top score' : undefined}>{#if top != null && bs === top}<Icon name="check" size={12} />{/if}{bs.toFixed(0)}</span>
              {:else}
                <span class="dash">—</span>
              {/if}
            </td>
          {/each}
        </tr>
        <tr>
          <th class="rowlabel" scope="row">Iterations</th>
          {#each cols as c (c.run.id)}
            <td>{c.run.iterations.length}</td>
          {/each}
        </tr>
        {#each dimensions as dim (dim)}
          {@const top = best(cols.map((c) => c.scores[dim]))}
          <tr>
            <th class="rowlabel" scope="row">{dim}</th>
            {#each cols as c (c.run.id)}
              {@const v = c.scores[dim]}
              <td>
                {#if v != null}
                  <span class="score {scoreClass(v)}" class:winner={top != null && v === top} title={top != null && v === top ? 'Top score' : undefined}>{#if top != null && v === top}<Icon name="check" size={12} />{/if}{v.toFixed(0)}</span>
                {:else}
                  <span class="dash">—</span>
                {/if}
              </td>
            {/each}
          </tr>
        {/each}
      </tbody>
    </table>
  </div>

  {#if pairRuns}
    <section class="blinded card" data-testid="blinded-pair-panel">
      <div class="blinded-head">
        <div>
          <h3>Blinded paired check</h3>
          <p class="blinded-lede">
            Masks candidate identities behind anonymized labels (X / Y) and reverses presentation order to detect evaluator position bias.
          </p>
        </div>
        <div class="blinded-actions">
          <label class="blinded-opt">
            <input type="checkbox" bind:checked={blindedRunJudge} />
            Run blinded judge agent
          </label>
          <button type="button" class="btn small" disabled={blindedBusy} onclick={runBlindedCheck}>
            {blindedBusy ? 'Running blinded check…' : 'Run blinded check'}
          </button>
        </div>
      </div>

      {#if blindedError}
        <p class="blinded-err"><Icon name="warning" size={12} /> {blindedError}</p>
      {/if}

      {#if blindedReport}
        <div class="blinded-summary" data-testid="blinded-verdict">
          <span
            class="score"
            class:good={!blindedReport.winner_withheld}
            class:ok={blindedReport.verdict === 'tie' || isScoreOnlyBlinded}
            class:bad={!isScoreOnlyBlinded && (blindedReport.verdict === 'unstable' || blindedReport.verdict === 'conflicting')}
          >
            {#if blindedReport.winner_withheld}
              <Icon name="warning" size={12} />
              {#if isScoreOnlyBlinded}
                Score-only comparison — blinded winner withheld
              {:else if blindedReport.verdict === 'unstable'}
                Unstable verdict — winner withheld
              {:else if blindedReport.verdict === 'conflicting'}
                Conflicting evidence — winner withheld
              {:else}
                Tie — winner withheld
              {/if}
            {:else}
              <Icon name="check" size={12} /> Winner: {blindedReport.winner}
            {/if}
          </span>
          <span class="stat mono">Δ {blindedReport.mean_delta >= 0 ? '+' : ''}{blindedReport.mean_delta.toFixed(2)}</span>
          <span class="stat mono">σ² {blindedReport.variance.toFixed(2)}</span>
          <span class="stat mono">SE {blindedReport.std_error.toFixed(2)}</span>
          <span class="stat mono">Stability {(blindedReport.stability_rate * 100).toFixed(0)}%</span>
        </div>

        {#if blindedReport.reasons.length > 0}
          <ul class="blinded-reasons">
            {#each blindedReport.reasons as reason, idx (idx)}
              <li>{reason}</li>
            {/each}
          </ul>
        {/if}

        {#if blindedReport.examples.length > 0}
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th class="rowlabel" scope="col">Example</th>
                  <th scope="col">Forward</th>
                  <th scope="col">Reversed</th>
                  <th scope="col">Paired Δ</th>
                  <th scope="col">Stability</th>
                </tr>
              </thead>
              <tbody>
                {#each blindedReport.examples as ex (ex.example_id)}
                  <tr>
                    <th class="rowlabel" scope="row">{ex.example_id}</th>
                    <td class="mono">{ex.forward_winner}</td>
                    <td class="mono">{ex.reversed_winner ?? '—'}</td>
                    <td class="mono">{ex.paired_delta >= 0 ? '+' : ''}{ex.paired_delta.toFixed(1)}</td>
                    <td>
                      {#if !ex.reversed_winner}
                        <span class="score ok">{blindedRunJudge ? 'Reversed missing' : 'Score-only'}</span>
                      {:else if ex.order_unstable}
                        <span class="score bad">{ex.position_bias_detected ? 'Position bias' : 'Unstable'}</span>
                      {:else}
                        <span class="score good">Stable</span>
                      {/if}
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {/if}
      {/if}
    </section>
  {/if}

  <LazyMount
    lazy={InsightsLazy}
    what="comparison rigor & reproducibility"
    variant="compact"
    props={{ runs }}
  />
</div>

<style>
  .cmp {
    padding: 16px 18px 60px;
    overflow: auto;
    height: 100%;
  }
  h2 {
    margin: 0 0 12px;
    font-size: var(--fs-l);
  }
  .table-wrap {
    overflow-x: auto;
  }
  table {
    border-collapse: collapse;
    width: 100%;
    font-size: var(--fs-s);
  }
  th,
  td {
    border: 1px solid var(--border);
    padding: 8px 10px;
    text-align: center;
    vertical-align: middle;
  }
  thead th {
    background: var(--surface-2);
  }
  .lede {
    margin: -6px 0 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .lede :global(svg) {
    vertical-align: -1px;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .rowlabel {
    text-align: start;
    font-weight: 600;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .major td {
    font-weight: 600;
  }
  .col-skill {
    font-weight: 600;
  }
  .col-cli {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .score {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    min-width: 28px;
    padding: 2px 8px;
    border-radius: 999px;
    font-weight: 600;
  }
  .score.good {
    background: var(--success-soft);
    color: var(--success);
  }
  .score.ok {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .score.bad {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .score.winner {
    outline: 2px solid color-mix(in srgb, var(--accent-text) 60%, transparent);
  }
  .dash {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
  /* Runs of the same skill differ by task: show it (clipped, full text in the header's title). */
  .col-task {
    max-width: 180px;
    margin: 2px auto 0;
    font-size: var(--fs-xs);
    font-weight: 400;
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .blinded {
    margin-block-start: 16px;
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .blinded-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }
  .blinded h3 {
    margin: 0;
    font-size: var(--fs-m);
  }
  .blinded-lede {
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .blinded-actions {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .blinded-opt {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    cursor: pointer;
  }
  .blinded-summary {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .stat {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    padding: 2px 6px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .blinded-reasons {
    margin: 0;
    padding-inline-start: 18px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .blinded-err {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--danger);
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
</style>
