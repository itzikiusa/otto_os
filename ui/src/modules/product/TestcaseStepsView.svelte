<script lang="ts">
  // A test case's preconditions, steps and expected result, read-only.
  import type { TestcaseSteps } from './types';

  let { steps }: { steps: TestcaseSteps } = $props();
</script>

{#if steps.preconditions.length > 0}
  <div class="steps-group">
    <div class="steps-label">Preconditions</div>
    <ul class="steps-list">
      {#each steps.preconditions as pre}
        <li>{pre}</li>
      {/each}
    </ul>
  </div>
{/if}

{#if steps.steps.length > 0}
  <div class="steps-group">
    <div class="steps-label">Steps</div>
    <ol class="steps-list">
      {#each steps.steps as step}
        <li>{step}</li>
      {/each}
    </ol>
  </div>
{/if}

{#if steps.expected}
  <div class="steps-group">
    <div class="steps-label">Expected result</div>
    <div class="expected-body">{steps.expected}</div>
  </div>
{/if}

<style>
  .steps-group {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .steps-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
  }
  .steps-list {
    margin: 0;
    padding-inline-start: 20px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .steps-list li {
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text);
  }
  .expected-body {
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text);
    background: color-mix(in srgb, var(--status-working) 6%, transparent);
    border-inline-start: 3px solid var(--status-working);
    padding: 6px 10px;
    border-radius: 0 var(--radius-s) var(--radius-s) 0;
  }
</style>
