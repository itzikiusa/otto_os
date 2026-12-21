<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import type { QrPairingDiagnosis } from '../../lib/phone/mobileUx';

  let { diagnosis }: { diagnosis: QrPairingDiagnosis } = $props();
</script>

<section class="pair-diag" aria-label="Pairing stage diagnosis">
  <div class="pair-diag-head">
    <Badge tone="bad" label={`Stage ${diagnosis.stageNumber} of 4 · ${diagnosis.stageLabel}`} />
  </div>
  <ol class="pair-steps">
    {#each diagnosis.steps as step (step.id)}
      <li class="pair-step" class:done={step.status === 'done'} class:failed={step.status === 'failed'}>
        <span class="pair-step-num">{step.number}.</span>
        <span>{step.label}</span>
      </li>
    {/each}
  </ol>
  <p class="pair-diag-copy">{diagnosis.cause}</p>
  <p class="pair-diag-next">{diagnosis.recovery}</p>
</section>

<style>
  .pair-diag {
    inline-size: 100%;
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-4);
    border-radius: var(--radius-m);
    border: 1px solid var(--separator);
    background: var(--surface-2);
    text-align: start;
    box-sizing: border-box;
  }
  .pair-diag-head {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    flex-wrap: wrap;
  }
  .pair-steps {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .pair-step {
    display: flex;
    align-items: center;
    gap: var(--sp-1);
  }
  .pair-step.done {
    color: var(--success);
  }
  .pair-step.failed {
    color: var(--danger);
    font-weight: 600;
  }
  .pair-step-num {
    font-family: var(--font-mono);
  }
  .pair-diag-copy, .pair-diag-next {
    margin: 0;
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .pair-diag-copy {
    color: var(--text);
  }
  .pair-diag-next {
    color: var(--text-dim);
  }
</style>
