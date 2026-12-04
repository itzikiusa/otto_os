<script lang="ts">
  // A preset's steps: run or skip each, hand its questions to AI, use several
  // models, and its time budget (lock waits extend it at run time).
  import type { FlowStepSpec } from '../../../lib/api/types';
  import { clampInt } from './flowModel';

  let { steps = $bindable() }: { steps: FlowStepSpec[] } = $props();
</script>

<fieldset class="fps">
  <legend>Steps</legend>
  <ol class="fps-list" data-testid="flow-edit-steps">
    {#each steps as s, i (s.key)}
      <li class="fps-row" class:off={!s.enabled}>
        <label class="fps-main" title={s.description}>
          <input type="checkbox" bind:checked={steps[i].enabled} disabled={!s.skippable && s.enabled} aria-label="Run {s.title}" data-testid="flow-step-{s.key}" />
          <span class="fps-n">{i + 1}</span>
          <span class="ellipsis">{s.title}</span>
        </label>
        <label class="fps-opt" title="The conductor answers this step’s questions"><input type="checkbox" bind:checked={steps[i].delegate_to_ai} disabled={!s.enabled} />AI answers</label>
        <label class="fps-opt" title="Run this step with several models and merge"><input type="checkbox" bind:checked={steps[i].multi_model} disabled={!s.enabled} />Multi-model</label>
        <label class="fps-opt" title="Time budget in minutes">
          <input class="input fps-min" type="number" min="1" max="240" value={Math.round(s.budget_secs / 60)} disabled={!s.enabled} aria-label="{s.title} budget in minutes" onchange={(e) => (steps[i].budget_secs = clampInt(e.currentTarget.value, 1, 240, 10) * 60)} />min
        </label>
      </li>
    {/each}
  </ol>
</fieldset>

<style>
  .fps {
    margin: 0;
    padding: 8px 10px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .fps legend {
    padding-inline: 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .fps-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .fps-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 12px;
    min-block-size: 30px;
    padding-inline: 4px;
    border-radius: var(--radius-s);
  }
  .fps-row:hover {
    background: var(--hover);
  }
  .fps-row.off .fps-main {
    color: var(--text-dim);
    text-decoration: line-through;
  }
  .fps-main {
    flex: 1 1 220px;
    display: flex;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .fps-n {
    inline-size: 18px;
    font-variant-numeric: tabular-nums;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: end;
  }
  .fps-opt {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fps-min {
    inline-size: 52px;
  }
</style>
