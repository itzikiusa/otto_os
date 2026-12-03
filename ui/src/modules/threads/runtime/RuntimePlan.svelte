<script lang="ts">
  // The running turn's plan above the composer (T3 Code's plan steps):
  // done steps tick green, the running one reads full strength. On a phone
  // (or one on its side) it is one line — "Plan 2/4 · the current step" — and
  // a tap opens every step, so a running turn's chrome stays small.
  import Icon from '../../../lib/components/Icon.svelte';
  import type { PlanArtifact } from '../../../lib/api/types';
  import { viewport } from '../../../lib/stores/viewport.svelte';

  let { plan }: { plan: PlanArtifact } = $props();
  const done = $derived(plan.steps.filter((s) => s.status === 'completed').length);
  const current = $derived(plan.steps.find((s) => s.status === 'running') ?? plan.steps.find((s) => s.status === 'pending'));
  // Mobile starts collapsed; desktop starts open and can also be collapsed.
  const small = $derived(viewport.navDrawer);
  let openPref = $state<boolean | null>(null);
  const open = $derived(openPref ?? !small);
</script>

{#if !open}
  <button type="button" class="rt-plan rt-plan-line" aria-expanded="false" data-testid="runtime-plan-line" onclick={() => (openPref = true)}>
    <Icon name="dot" size={12} />
    <span class="ellipsis" dir="auto">Plan {done}/{plan.steps.length}{current ? ` · ${current.text}` : ''}</span>
    <Icon name="chevronDown" size={12} />
  </button>
{:else}
  <div class="rt-plan" data-testid="runtime-plan">
    <button type="button" class="rt-plan-head" aria-expanded="true" onclick={() => (openPref = false)}>
      <span class="ellipsis">Plan {done}/{plan.steps.length}</span>
      <Icon name="chevronUp" size={12} />
    </button>
    <ol class="rt-plan-steps" aria-label="Plan">
      {#each plan.steps as s (s.id)}
        <li class="step-{s.status}" dir="auto"><Icon name={s.status === 'completed' ? 'check' : 'dot'} size={12} />{s.text}</li>
      {/each}
    </ol>
  </div>
{/if}

<style>
  .rt-plan {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin: 0;
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text-dim);
    font-size: var(--fs-s);
    list-style: none;
  }
  .rt-plan li {
    display: flex;
    align-items: center;
    gap: 6px;
    overflow-wrap: anywhere;
  }
  .rt-plan .step-running {
    color: var(--text);
  }
  .rt-plan .step-completed {
    color: var(--success);
  }
  .rt-plan-line {
    flex-direction: row;
    align-items: center;
    gap: 6px;
    inline-size: 100%;
    min-inline-size: 0;
    min-block-size: var(--hit-min);
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .rt-plan-line .ellipsis {
    flex: 1;
    min-inline-size: 0;
    color: var(--text);
  }
  .rt-plan-steps {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .rt-plan-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    inline-size: 100%;
    padding: 0 0 2px;
    border: 0;
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-align: start;
    cursor: pointer;
  }
  .rt-plan-head:hover {
    color: var(--text);
  }
  .rt-plan-head:focus-visible,
  .rt-plan-line:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
</style>
