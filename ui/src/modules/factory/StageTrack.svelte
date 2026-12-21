<script lang="ts">
  // A work item's six-step track (Spec → Ship): one segment per stage, filled
  // when done, striped while it needs you or fails. Never colour alone: the
  // segments are decoration with a full text alternative ("Spec done, Plan
  // done, Build working, …") for assistive tech and as the tooltip.
  import type { FactoryStage, StageStatus } from '../../lib/api/types';
  import { trackText } from './factoryModel';

  let { stages }: { stages: readonly { stage: FactoryStage; status: StageStatus }[] } = $props();
  const shown = $derived(stages.filter((s) => s.stage !== 'deploy'));
  const text = $derived(trackText(shown));
</script>

<span class="track" role="img" aria-label="Stages: {text}" title={text} data-testid="stage-track">
  {#each shown as s (s.stage)}
    <span class="seg {s.status}"></span>
  {/each}
</span>

<style>
  .track {
    display: inline-flex;
    gap: var(--sp-1);
    align-items: center;
    flex: none;
  }
  .seg {
    inline-size: 12px;
    block-size: 4px;
    border-radius: 999px;
    background: var(--border-strong);
  }
  .seg.done {
    background: var(--text-dim);
  }
  .seg.running {
    background: var(--accent-solid);
  }
  .seg.needs_you {
    background: var(--warning);
    block-size: 6px;
  }
  .seg.failing {
    background: var(--danger);
    block-size: 6px;
  }
  .seg.skipped {
    background: transparent;
    border: 1px dashed var(--border-strong);
  }
</style>
