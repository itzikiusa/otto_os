<script lang="ts">
  // A flow's steps, in order: run it or not, who answers its questions,
  // several planners side by side, and its own time.
  import type { FlowPresetConfig, FlowStepSpec } from '../../../lib/api/types';
  import Switch from '../../../lib/components/Switch.svelte';
  import { durationWords, sameValue } from '../flowFields';

  interface Props {
    config: FlowPresetConfig;
    base: FlowPresetConfig;
    disabled?: boolean;
    onchange: (path: string, value: unknown) => void;
  }
  let { config, base, disabled = false, onchange }: Props = $props();
  const fallback = $derived(config.default_step_budget_secs > 0 ? durationWords(config.default_step_budget_secs) : 'No limit');
  const set = (i: number, patch: Partial<FlowStepSpec>): void => onchange('steps', config.steps.map((s, j) => (j === i ? { ...s, ...patch } : s)));
  const was = (s: FlowStepSpec): FlowStepSpec | undefined => base.steps.find((b) => b.key === s.key);
  function time(e: Event & { currentTarget: HTMLInputElement }, i: number): void {
    const raw = e.currentTarget.value.trim();
    const n = raw === '' ? 0 : Number(raw);
    if (Number.isFinite(n) && n >= 0 && n <= 10_080) set(i, { budget_secs: Math.round(n * 60) });
    else if (e.type === 'blur') e.currentTarget.value = config.steps[i].budget_secs ? String(config.steps[i].budget_secs / 60) : '';
  }
</script>

<ol class="se" data-testid="flow-edit-steps">
  {#each config.steps as s, i (s.key)}
    {@const b = was(s)}
    <li class="se-row" class:off={!s.enabled}>
      <div class="se-head">
        <Switch checked={s.enabled} label="Run {s.title}" disabled={disabled || (!s.skippable && s.enabled)} title={!s.skippable ? 'Every flow needs this step' : undefined} onchange={(v) => set(i, { enabled: v })} />
        <div class="se-text">
          <h4>{i + 1}. {s.title}</h4>
          {#if s.description}<p dir="auto">{s.description}</p>{/if}
        </div>
      </div>
      {#if s.enabled}
        <div class="se-opts">
          <label class="checkbox-row"><input type="checkbox" checked={s.delegate_to_ai} {disabled} onchange={(e) => set(i, { delegate_to_ai: e.currentTarget.checked })} />Lead answers its questions</label>
          {#if s.kind === 'plan' || s.kind === 'scan'}
            <label class="checkbox-row"><input type="checkbox" checked={s.multi_model} {disabled} onchange={(e) => set(i, { multi_model: e.currentTarget.checked })} />Several planners</label>
          {/if}
          <label class="se-time">Time <input class="input" inputmode="decimal" dir="ltr" value={s.budget_secs ? s.budget_secs / 60 : ''} placeholder={fallback} {disabled} aria-label="{s.title}: time in minutes" onchange={(e) => time(e, i)} onblur={(e) => time(e, i)} />{#if s.budget_secs}<span>min</span>{/if}</label>
          {#if b && !sameValue(b, s)}<button type="button" class="btn small ghost" {disabled} aria-label="Reset {s.title}" onclick={() => set(i, b)}>Reset step</button>{/if}
        </div>
      {:else if b?.enabled}
        <div class="se-opts"><span class="se-changed">Skipped here</span></div>
      {/if}
    </li>
  {/each}
</ol>
<p class="se-note">“Several planners” uses the extra planners on the Models tab. Steps marked required can’t be turned off.</p>

<style>
  .se {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .se-row {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding-block: var(--sp-5);
    border-block-start: 1px solid var(--separator);
  }
  .se-row:first-child {
    border-block-start: 0;
  }
  .se-head {
    display: flex;
    gap: var(--sp-5);
    align-items: flex-start;
  }
  .se-text {
    min-inline-size: 0;
  }
  h4 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 500;
  }
  .off h4 {
    color: var(--text-dim);
  }
  .se-text p,
  .se-note {
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .se-opts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3) var(--sp-6);
    padding-inline-start: 44px;
    font-size: var(--fs-s);
  }
  .se-opts .checkbox-row {
    font-size: var(--fs-s);
  }
  .se-time {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
  }
  .se-time :global(.input) {
    inline-size: 92px;
  }
  .se-changed {
    color: var(--accent-text);
  }
  @media (max-width: 1024px) {
    .se :global(.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
