<script lang="ts">
  // Causal failure isolation (OT-25.01) and equivalent-run failure history /
  // rerun advisory (OT-25.02) card shared by GitHub Actions and Jenkins.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import {
    classificationMeta,
    type ActionableFailureGroup,
    type EquivalentRunOutcome,
    type FailureCategory,
    type FailureIsolation,
    type RunRerunAdvisory,
  } from './ciAnalysisModel';

  interface Props {
    isolation: FailureIsolation;
    advisory?: RunRerunAdvisory | null;
    /** Jump to a representative job or stage log. */
    onselectjob?: (jobId: string) => void;
    /** Launch OT-25.26 read-only investigation for a specific failing job/stage. */
    oninvestigate?: (jobId: string, jobName: string) => void;
    /** Scoped rerun for a single confirmed intermittent flake (never blind rerun). */
    onscopedrerun?: (jobId: string, jobName: string) => void;
  }

  let { isolation, advisory = null, onselectjob, oninvestigate, onscopedrerun }: Props = $props();

  let expanded = $state(true);
  let showCascades = $state(false);

  const actionable = $derived([...isolation.origins, ...isolation.independent_failures]);
  const totalCascades = $derived(
    isolation.cascade_skipped_count + isolation.cascade_canceled_count + isolation.cascade_failed_count,
  );
  const compByKey = $derived(new Map((advisory?.comparisons ?? []).map((c) => [c.target_key, c])));

  function categoryLabel(cat: FailureCategory): string {
    switch (cat) {
      case 'shared_setup': return 'Shared setup';
      case 'test_failure': return 'Test failure';
      case 'build_failure': return 'Build failure';
      case 'infrastructure': return 'Infrastructure';
      default: return 'Failure';
    }
  }

  function outcomeGlyph(o: EquivalentRunOutcome): { text: string; tone: string; label: string } {
    switch (o.outcome) {
      case 'pass': return { text: 'P', tone: 'ok', label: `#${o.run_number} passed` };
      case 'same_failure': return { text: 'F', tone: 'bad', label: `#${o.run_number} same failure` };
      case 'other_failure': return { text: 'O', tone: 'warn', label: `#${o.run_number} different failure` };
      default: return { text: '·', tone: 'dim', label: `#${o.run_number} skipped` };
    }
  }

  function groupForTarget(targetKey: string): ActionableFailureGroup | undefined {
    return actionable.find((g) => g.group_id === targetKey);
  }
</script>

{#if isolation.actionable_count > 0}
  <section class="triage" aria-label="Failure isolation and rerun analysis" data-testid="ci-triage-card">
    <div class="triage-bar">
      <button
        type="button"
        class="triage-toggle"
        aria-expanded={expanded}
        onclick={() => (expanded = !expanded)}
        data-testid="ci-triage-toggle"
      >
        <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />
        <span class="triage-title">Failure isolation</span>
      </button>
      <Badge tone="bad" label={plural(isolation.origin_count, 'origin')} />
      {#if isolation.independent_count > 0}
        <Badge tone="warn" label="{isolation.independent_count} independent" />
      {/if}
      {#if totalCascades > 0}
        <Badge tone="neutral" variant="outline" label="{totalCascades} cascade" />
      {/if}
      {#if advisory?.suppress_blind_rerun}
        <Badge tone="bad" variant="outline" label="Rerun suppressed" testid="ci-rerun-suppressed" />
      {:else if advisory?.overall_suggest_rerun}
        <Badge tone="warn" variant="outline" label="Flaky · scoped rerun ok" />
      {/if}
    </div>

    {#if expanded}
      <div class="triage-body">
        {#if advisory?.suppress_blind_rerun && advisory.suppress_reason}
          <div class="suppress-banner" data-testid="ci-rerun-suppress-reason">
            <Icon name="warning" size={14} />
            <span>{advisory.suppress_reason}</span>
          </div>
        {/if}

        <ul class="groups" aria-label="Actionable failures">
          {#each actionable as g (g.group_id)}
            {@const cmp = compByKey.get(g.group_id)}
            {@const cls = cmp ? classificationMeta(cmp.classification) : null}
            <li class="grp" class:is-origin={g.role === 'origin'} data-testid="ci-triage-group" data-role={g.role}>
              <div class="grp-top">
                <Badge
                  tone={g.role === 'origin' ? 'bad' : 'warn'}
                  label={g.role === 'origin' ? 'Origin' : 'Independent'}
                />
                <Badge tone="neutral" variant="outline" label={categoryLabel(g.category)} />
                {#if g.variant_count > 1}
                  <Badge tone="info" variant="outline" label="{g.variant_count} of {g.total_matrix_variants} variants" />
                {/if}
                {#if cls}
                  <Badge tone={cls.tone} label={cls.label} testid="ci-history-badge" />
                {/if}
                <strong class="grp-name" dir="auto">{g.node_name}</strong>
                {#if g.failed_step && g.failed_step.toLowerCase() !== g.node_name.toLowerCase()}
                  <span class="grp-step mono" dir="auto">{g.failed_step}</span>
                {/if}
                <div class="grp-actions">
                  {#if onselectjob}
                    <button
                      type="button"
                      class="btn small ghost"
                      onclick={() => onselectjob(g.representative_job_id)}
                      title="Open representative log for {g.representative_job_name}"
                    >
                      View log
                    </button>
                  {/if}
                  {#if cmp?.suggest_rerun && onscopedrerun}
                    <button
                      type="button"
                      class="btn small"
                      onclick={() => onscopedrerun(g.representative_job_id, g.representative_job_name)}
                      data-testid="ci-scoped-rerun-btn"
                    >
                      <Icon name="refresh" size={12} /> Rerun only this
                    </button>
                  {:else if oninvestigate}
                    <button
                      type="button"
                      class="btn small"
                      onclick={() => oninvestigate(g.representative_job_id, g.representative_job_name)}
                      data-testid="ci-triage-investigate-btn"
                    >
                      <Icon name="assistant" size={12} /> Investigate…
                    </button>
                  {/if}
                </div>
              </div>

              <p class="grp-summary" dir="auto">{g.summary}</p>

              {#if g.common_axes.length > 0}
                <p class="grp-meta">Shared failing axes: <span class="mono">{g.common_axes.join(', ')}</span></p>
              {/if}

              {#if cmp}
                <div class="hist-row" data-testid="ci-failure-history">
                  <span class="hist-label">Recent equivalent runs:</span>
                  {#if cmp.recent_outcomes.length > 0}
                    <ol class="hist-dots" aria-label="Recent outcomes for {g.node_name}">
                      {#each cmp.recent_outcomes.slice(0, 8) as o (o.run_id)}
                        {@const gl = outcomeGlyph(o)}
                        <li class="hist-dot tone-{gl.tone}" title="{gl.label}{o.commit_sha ? ` (${o.commit_sha.slice(0, 7)})` : ''}">
                          <span aria-hidden="true">{gl.text}</span>
                          <span class="sr-only">{gl.label}</span>
                        </li>
                      {/each}
                    </ol>
                  {:else}
                    <span class="hist-none">No prior equivalent runs</span>
                  {/if}
                  <span class="hist-rationale" dir="auto">{cmp.rationale}</span>
                </div>
              {/if}
            </li>
          {/each}
        </ul>

        {#if advisory && advisory.scoped_follow_ups.length > 1}
          <div class="followups" data-testid="ci-scoped-followups">
            <span class="fu-head">Recommended scoped order:</span>
            <ol class="fu-list">
              {#each advisory.scoped_follow_ups as fu, i (fu.target_key)}
                {@const grp = groupForTarget(fu.target_key)}
                <li>
                  <span class="fu-num">{i + 1}.</span>
                  <strong dir="auto">{fu.label}</strong>
                  <span class="fu-detail" dir="auto">— {fu.detail}</span>
                  {#if fu.action === 'scoped_rerun' && grp && onscopedrerun}
                    <button type="button" class="btn link small" onclick={() => onscopedrerun(grp.representative_job_id, grp.representative_job_name)}>Run scoped retry</button>
                  {/if}
                </li>
              {/each}
            </ol>
          </div>
        {/if}

        {#if totalCascades > 0}
          <div class="cascades">
            <button
              type="button"
              class="btn link small"
              aria-expanded={showCascades}
              onclick={() => (showCascades = !showCascades)}
              data-testid="ci-cascades-toggle"
            >
              {showCascades ? 'Hide' : 'Show'} {plural(totalCascades, 'cascade effect')} ({isolation.cascade_skipped_count} skipped, {isolation.cascade_canceled_count} canceled{isolation.cascade_failed_count ? `, ${isolation.cascade_failed_count} failed downstream` : ''})
            </button>
            {#if showCascades}
              <ul class="cascade-list">
                {#each isolation.cascades.slice(0, 40) as c, i (`${c.node_key}-${c.job_id ?? i}`)}
                  <li>
                    <span class="mono" dir="auto">{c.node_name}</span>
                    <span class="c-reason">{c.reason}</span>
                  </li>
                {/each}
              </ul>
            {/if}
          </div>
        {/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  .triage {
    margin-block: 4px 8px;
    margin-inline: 16px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .triage-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 10px;
  }
  .triage-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 2px 4px;
    border: 0;
    background: none;
    color: var(--text);
    font-size: var(--fs-s);
    font-weight: 600;
    cursor: pointer;
    border-radius: var(--radius-s);
  }
  .triage-toggle:hover {
    background: var(--hover);
  }
  .triage-body {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-block: 0 10px;
    padding-inline: 10px;
    border-block-start: 1px solid var(--separator);
    padding-block-start: 8px;
  }
  .suppress-banner {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding-block: 6px;
    padding-inline: 10px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--text);
    line-height: 1.4;
  }
  .suppress-banner :global(svg) {
    color: var(--warning);
    flex: none;
    margin-block-start: 2px;
  }
  .groups {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .grp {
    padding-block: 8px;
    padding-inline: 10px;
    border: 1px solid var(--separator);
    border-inline-start: 3px solid var(--warning);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .grp.is-origin {
    border-inline-start-color: var(--danger);
  }
  .grp-top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .grp-name {
    font-weight: 600;
    color: var(--text);
  }
  .grp-step {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .grp-actions {
    margin-inline-start: auto;
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .grp-summary,
  .grp-meta {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.4;
  }
  .hist-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding-block-start: 4px;
    border-block-start: 1px solid var(--separator);
    font-size: var(--fs-xs);
  }
  .hist-label,
  .hist-none,
  .hist-rationale {
    color: var(--text-dim);
  }
  .hist-dots {
    list-style: none;
    margin: 0;
    padding: 0;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .hist-dot {
    inline-size: 18px;
    block-size: 18px;
    border-radius: var(--radius-s);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .hist-dot.tone-ok {
    background: var(--success-soft);
    color: var(--success);
  }
  .hist-dot.tone-bad {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .hist-dot.tone-warn {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .hist-dot.tone-dim {
    background: var(--surface);
    color: var(--text-dim);
    border: 1px solid var(--separator);
  }
  .followups {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block: 6px;
    padding-inline: 10px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .fu-head {
    font-weight: 600;
    color: var(--text);
  }
  .fu-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .fu-list li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
  }
  .fu-num,
  .fu-detail {
    color: var(--text-dim);
  }
  .cascades {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
  }
  .cascade-list {
    list-style: none;
    margin: 0;
    padding: 0;
    inline-size: 100%;
    max-block-size: 160px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: var(--fs-xs);
  }
  .cascade-list li {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    color: var(--text-dim);
  }
  .c-reason {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
