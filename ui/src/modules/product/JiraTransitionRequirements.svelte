<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import type { TransitionPreflightResult } from './intelligence/types';

  let { report, ondismiss }: {
    report: TransitionPreflightResult;
    ondismiss: () => void;
  } = $props();
</script>

<div class="transition-preflight" role="group" aria-label="Jira transition requirements">
  <div class="tp-head">
    <span class="tp-title">
      Required before “{report.transition_name}” → {report.to_status}
    </span>
    <button
      type="button"
      class="tp-dismiss"
      aria-label="Dismiss transition requirements"
      title="Dismiss transition requirements"
      onclick={ondismiss}
    >
      <Icon name="x" size={12} />
    </button>
  </div>
  <ul class="tp-list">
    {#each [...report.missing_fields, ...report.invalid_fields] as f (f.key)}
      <li class="tp-item">
        <strong>{f.name}</strong> ({f.schema_type}): {f.reason}
        {#if f.allowed_values.length > 0}
          <span class="tp-allowed">Allowed: {f.allowed_values.join(', ')}</span>
        {/if}
      </li>
    {/each}
  </ul>
</div>

<style>
  .transition-preflight {
    margin-block-start: var(--sp-3);
    padding: var(--sp-3);
    border-radius: var(--radius-s);
    border: 1px solid color-mix(in srgb, var(--danger) 35%, var(--border));
    background: var(--danger-soft);
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .tp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .tp-title {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--danger);
  }
  .tp-dismiss {
    border: 0;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    padding: 2px;
    display: inline-flex;
    align-items: center;
  }
  .tp-list {
    margin: 0;
    padding-inline-start: var(--sp-4);
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .tp-allowed {
    color: var(--text-dim);
    margin-inline-start: var(--sp-2);
  }
</style>
