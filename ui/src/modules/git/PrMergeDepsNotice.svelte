<script lang="ts">
  // OT-14.03: Prerequisite landing-order notice inside PrMergeModal.
  // Surfaces blocking cross-repo prerequisites and offers 1-click re-pointing
  // when a prerequisite PR has been superseded.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { formatPrRef, type LandingPlan, type PrRef } from './prDependencyGraph';

  interface Props {
    plan: LandingPlan;
    disabled?: boolean;
    onrepoint: (oldPrerequisite: PrRef) => void;
  }
  let { plan, disabled = false, onrepoint }: Props = $props();
  const blocked = $derived(plan.status !== 'ready');
</script>

{#if plan.directPrerequisites.length > 0 || plan.hasCycle}
  <div
    class="dep-notice"
    class:blocked
    role="group"
    aria-label="Landing prerequisites"
    data-testid="pr-merge-deps-notice"
    data-dep-plan-status={plan.status}
  >
    <div class="dep-head">
      <Icon name={blocked ? 'warning' : 'check'} size={14} />
      <span class="dep-title">
        {blocked ? 'Landing prerequisites not met' : 'Landing prerequisites satisfied'}
      </span>
      <Badge
        tone={plan.status === 'ready' ? 'ok' : plan.status === 'cycle' ? 'bad' : 'warn'}
        label={plan.status === 'ready' ? 'Ready' : plan.status === 'cycle' ? 'Cycle' : 'Blocked'}
      />
    </div>
    {#if plan.landingOrder.length > 1}
      <div class="dep-seq mono" dir="ltr">
        {#each plan.landingOrder as step, i (step.key)}
          {#if i > 0}<span class="dim"> → </span>{/if}
          <span class:target={step.isTarget}>{formatPrRef(step.node)}</span>
        {/each}
      </div>
    {/if}
    {#if plan.blockingReasons.length > 0}
      <ul class="dep-reasons">
        {#each plan.blockingReasons as reason (reason)}
          <li>{reason}</li>
        {/each}
      </ul>
    {/if}
    {#if plan.supersededActions.length > 0}
      <div class="dep-actions">
        {#each plan.supersededActions as act (act.oldPrerequisite.repoId + '#' + act.oldPrerequisite.prNumber)}
          <button
            type="button"
            class="btn small primary"
            {disabled}
            onclick={() => onrepoint(act.oldPrerequisite)}
          >
            Re-point #{act.oldPrerequisite.prNumber} → #{act.replacement.prNumber}
          </button>
        {/each}
      </div>
    {/if}
  </div>
{/if}

<style>
  .dep-notice {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 12px;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .dep-notice.blocked {
    border-color: color-mix(in srgb, var(--warning) 45%, var(--border));
    background: var(--warning-soft);
  }
  .dep-head {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--success);
  }
  .dep-notice.blocked .dep-head {
    color: var(--warning);
  }
  .dep-title {
    font-weight: 600;
    color: var(--text);
  }
  .dep-seq {
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .dep-seq .target {
    color: var(--text);
    font-weight: 600;
  }
  .dep-reasons {
    margin: 0;
    padding-inline-start: 16px;
    color: var(--text);
    line-height: 1.45;
  }
  .dep-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>