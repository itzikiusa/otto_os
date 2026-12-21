<script lang="ts">
  // Story quality & domain consistency review panel:
  // OT-32.05, OT-32.06, OT-32.15, OT-32.16, OT-32.17, OT-32.20, OT-32.21.
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import {
    checkAndRestoreTerminology,
    classifyRequirementLifecycle,
    detectNumericLimitConflicts,
    findMissingNegativeTestCases,
    findMutuallyExclusiveExamples,
    findUndefinedDomainTerms,
    suggestDeliverySplits,
  } from './storyQuality';
  import type { LinkedStoryDoc } from './types';

  interface Props {
    storyKey: string;
    storyTitle: string;
    localDraftMd: string;
    originalDraftMd?: string;
    remoteFixtureMd?: string | null;
    linkedStories?: LinkedStoryDoc[];
    existingTestTitles?: string[];
    onApplyRestoredRewrite?: (restoredMd: string) => void;
  }

  let {
    storyKey,
    storyTitle,
    localDraftMd,
    originalDraftMd = '',
    remoteFixtureMd = null,
    linkedStories = [],
    existingTestTitles = [],
    onApplyRestoredRewrite,
  }: Props = $props();

  let expanded = $state(false);

  const exclusivePairs = $derived(findMutuallyExclusiveExamples(localDraftMd, remoteFixtureMd));
  const undefinedTerms = $derived(
    findUndefinedDomainTerms({ key: storyKey, title: storyTitle, body_md: localDraftMd }, linkedStories),
  );
  const splitReport = $derived(suggestDeliverySplits(localDraftMd, remoteFixtureMd));
  const negativeGaps = $derived(findMissingNegativeTestCases(localDraftMd, existingTestTitles, remoteFixtureMd));
  const numericConflicts = $derived(detectNumericLimitConflicts(localDraftMd, remoteFixtureMd));
  const lifecycle = $derived(classifyRequirementLifecycle(localDraftMd, remoteFixtureMd));
  const termCheck = $derived(
    originalDraftMd && originalDraftMd !== localDraftMd
      ? checkAndRestoreTerminology(originalDraftMd, localDraftMd)
      : null,
  );

  const attentionCount = $derived(
    exclusivePairs.length +
      undefinedTerms.length +
      numericConflicts.length +
      negativeGaps.missing_count +
      (termCheck?.drift_count ?? 0) +
      lifecycle.misclassified_warnings.length,
  );
</script>

<section class="sq-panel" aria-label="Story quality checks">
  <button
    type="button"
    class="sq-toggle"
    aria-expanded={expanded}
    onclick={() => (expanded = !expanded)}
  >
    <span class="sq-head-left">
      <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={14} />
      <span class="sq-title">Story quality &amp; consistency</span>
    </span>
    <span class="sq-badges">
      {#if attentionCount > 0}
        <Badge tone="warn" label={plural(attentionCount, 'finding')} />
      {:else}
        <Badge tone="ok" label="Consistent" />
      {/if}
      {#if splitReport.should_split}
        <Badge tone="info" variant="outline" label={`${splitReport.independent_cluster_count} slices`} />
      {/if}
      {#if lifecycle.withdrawn.length > 0}
        <Badge tone="neutral" variant="outline" label={`${lifecycle.withdrawn.length} withdrawn`} />
      {/if}
    </span>
  </button>

  {#if expanded}
    <div class="sq-body">
      {#if exclusivePairs.length > 0}
        <div class="sq-block">
          <div class="sq-block-head">
            <span class="sq-label">Mutually exclusive examples</span>
            <Badge tone="bad" label={plural(exclusivePairs.length, 'conflict')} />
          </div>
          {#each exclusivePairs as pair (pair.id)}
            <div class="sq-item">
              <div class="sq-meta">{pair.example_a_id} vs {pair.example_b_id} · {pair.conflict_axis}</div>
              <p class="sq-copy">{pair.explanation}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if numericConflicts.length > 0}
        <div class="sq-block">
          <div class="sq-block-head">
            <span class="sq-label">Numeric limit conflicts</span>
            <Badge tone="bad" label={plural(numericConflicts.length, 'mismatch')} />
          </div>
          {#each numericConflicts as c (c.id)}
            <div class="sq-item">
              <div class="sq-meta">{c.observed_value} {c.observed_unit} vs {c.bound_kind} limit</div>
              <p class="sq-copy">{c.explanation}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if termCheck && termCheck.drift_count > 0}
        <div class="sq-block">
          <div class="sq-block-head">
            <span class="sq-label">User terminology drift</span>
            <Badge tone="warn" label={plural(termCheck.drift_count, 'term')} />
          </div>
          {#each termCheck.drifts as drift (`${drift.user_term}:${drift.drifted_term}`)}
            <div class="sq-item">
              <span class="sq-copy">“{drift.drifted_term}” → <strong>{drift.user_term}</strong></span>
            </div>
          {/each}
          {#if onApplyRestoredRewrite}
            <button
              type="button"
              class="btn small"
              onclick={() => onApplyRestoredRewrite(termCheck.preserved_rewrite_md)}
            >
              Restore user terminology
            </button>
          {/if}
        </div>
      {/if}

      {#if undefinedTerms.length > 0}
        <div class="sq-block">
          <div class="sq-block-head">
            <span class="sq-label">Undefined domain terms</span>
            <Badge tone="warn" label={plural(undefinedTerms.length, 'term')} />
          </div>
          {#each undefinedTerms as t (t.term)}
            <div class="sq-item">
              <div class="sq-meta">{t.term} · {plural(t.story_count, 'story')}</div>
              <p class="sq-copy">{t.suggested_action}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if splitReport.should_split}
        <div class="sq-block">
          <div class="sq-block-head">
            <span class="sq-label">Suggested delivery splits</span>
            <Badge tone="info" label={plural(splitReport.suggestions.length, 'unit')} />
          </div>
          {#each splitReport.suggestions as unit (unit.id)}
            <div class="sq-item">
              <div class="sq-meta">{unit.title} ({unit.estimated_share_pct}%)</div>
              <p class="sq-copy">{unit.rationale}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if negativeGaps.missing_count > 0}
        <div class="sq-block">
          <div class="sq-block-head">
            <span class="sq-label">Missing negative test cases</span>
            <Badge tone="warn" label={plural(negativeGaps.missing_count, 'gap')} />
          </div>
          {#each negativeGaps.missing_cases as gap (gap.id)}
            <div class="sq-item">
              <div class="sq-meta">{gap.requirement_ref} · {gap.category}</div>
              <p class="sq-copy">{gap.suggested_title} — {gap.expected_rejection}</p>
            </div>
          {/each}
        </div>
      {/if}

      <div class="sq-block">
        <div class="sq-block-head">
          <span class="sq-label">Requirement lifecycle</span>
          <Badge tone="neutral" variant="outline" label={`${lifecycle.completion_pct_of_active_scope}% of active scope`} />
        </div>
        <div class="sq-lifecycle-row">
          <span>Active: {lifecycle.active.length}</span>
          <span>Completed: {lifecycle.completed.length}</span>
          <span>Withdrawn: {lifecycle.withdrawn.length}</span>
          <span>Deferred: {lifecycle.deferred.length}</span>
        </div>
        {#each lifecycle.misclassified_warnings as warn (warn)}
          <p class="sq-warn">{warn}</p>
        {/each}
      </div>
    </div>
  {/if}
</section>

<style>
  .sq-panel {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    margin-block: var(--sp-4);
  }
  .sq-toggle {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-5);
    background: transparent;
    border: 0;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    font-size: var(--fs-s);
  }
  .sq-toggle:hover {
    background: var(--hover);
  }
  .sq-head-left,
  .sq-badges,
  .sq-block-head,
  .sq-lifecycle-row {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    flex-wrap: wrap;
  }
  .sq-title,
  .sq-label {
    font-weight: 500;
    font-size: var(--fs-s);
  }
  .sq-body {
    border-top: 1px solid var(--border);
    padding-block: var(--sp-4);
    padding-inline: var(--sp-5);
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .sq-block {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .sq-item {
    padding-inline-start: var(--sp-4);
    border-inline-start: 2px solid var(--border-strong);
  }
  .sq-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sq-copy {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .sq-warn {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .sq-lifecycle-row {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
