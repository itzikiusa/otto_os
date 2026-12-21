<script lang="ts">
  // The running turn's plan above the composer (T3 Code's plan steps):
  // done steps tick green, the running one reads full strength. On a phone
  // (or one on its side) it is one line — "Plan 2/4 · the current step" — and
  // a tap opens every step, so a running turn's chrome stays small.
  import Icon from '../../../lib/components/Icon.svelte';
  import type { PlanArtifact } from '../../../lib/api/types';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import type { PlanStepSupersession } from './planSupersession';

  let {
    plan,
    supersededByStep,
    onjumpsupersession,
  }: {
    plan: PlanArtifact;
    supersededByStep?: ReadonlyMap<string, PlanStepSupersession>;
    onjumpsupersession?: (s: PlanStepSupersession) => void;
  } = $props();
  const done = $derived(plan.steps.filter((s) => s.status === 'completed').length);
  const current = $derived(plan.steps.find((s) => s.status === 'running') ?? plan.steps.find((s) => s.status === 'pending'));
  // Mobile starts collapsed; desktop starts open and can also be collapsed.
  const small = $derived(viewport.navDrawer);
  let openPref = $state<boolean | null>(null);
  const open = $derived(openPref ?? !small);
  let steps = $state<HTMLOListElement | null>(null);
  const active = $derived(current?.id);
  // Keep the current step in the small plan viewport. Re-evaluate only
  // when it changes, so reading a different step never moves the thread.
  $effect(() => {
    if (!steps || !active) return;
    const step = steps.querySelector<HTMLElement>('[aria-current="step"]');
    if (!step) return;
    const y = step.getBoundingClientRect().top - steps.getBoundingClientRect().top;
    if (y < 0 || y + step.clientHeight > steps.clientHeight) steps.scrollTop += y - steps.clientHeight / 3;
  });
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
    <ol bind:this={steps} class="rt-plan-steps" aria-label="Plan">
      {#each plan.steps as s (s.id)}
        {@const sup = supersededByStep?.get(s.id)}
        <li class="step-{s.status}" class:step-superseded={!!sup} dir="auto" aria-current={s.id === active ? 'step' : undefined}>
          <Icon name={s.status === 'completed' ? 'check' : 'dot'} size={12} />
          <span class="rt-plan-text">{s.text}</span>
          {#if sup}
            <button
              type="button"
              class="rt-plan-sup"
              title={`${sup.badgeText} — ${sup.editSummary}`}
              data-testid="runtime-plan-superseded"
              onclick={() => onjumpsupersession?.(sup)}
            >
              {sup.badgeText}
            </button>
          {/if}
        </li>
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
    flex-shrink: 0;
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
  .rt-plan .step-superseded .rt-plan-text {
    text-decoration: line-through;
    color: var(--text-dim);
  }
  .rt-plan-text {
    flex: 1;
    min-inline-size: 0;
  }
  .rt-plan-sup {
    padding-block: 1px;
    padding-inline: 6px;
    border: 1px solid color-mix(in srgb, var(--warning) 40%, var(--border));
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
    flex-shrink: 0;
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
    max-block-size: min(156px, 18cqb);
    overflow-y: auto;
    overscroll-behavior: contain;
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
