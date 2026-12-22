<script lang="ts">
  // loop: max iterations / until, and a structured sub-step editor — the loop
  // body runs these in order each iteration. Agent sub-steps expose Provider +
  // Model + Prompt directly (no more raw-JSON editing to set a provider).
  import type { NodeTypeSpec, WorkflowNode } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { agentProviders, defaultAgentProvider } from '../../../lib/providers';
  import { safeJsonParseResult } from '../../../lib/safeJson';
  import { providerName } from '../editor/nodeSummary';
  import ThreadAccess from './ThreadAccess.svelte';
  import JsonLabel from './JsonLabel.svelte';
  import {
    THREAD_KINDS, LOOP_AGENT_KINDS, LOOP_STEP_KINDS, loopSteps as loopStepsOf, loopStepParam as stepParam, loopStepParamList as stepParamList,
    loopStepSummarizer as stepSummarizer, newStepParams, paramBool, paramJson, paramNum, paramStr, withLoopStepParam, withLoopStepSummarizer,
    type LoopStep, type SetParam,
  } from './util';

  let { node, set, onzoom, types = [] }: { node: WorkflowNode; set: SetParam; onzoom: (field: string, label: string) => void; types?: readonly NodeTypeSpec[] } = $props();
  const steps = $derived(loopStepsOf(node));
  /** The engine's cap: 10 rounds, 50 when an active-time budget bounds the loop (criteria.rs LoopBudget). */
  const cap = $derived(typeof (node.params as Record<string, unknown> | null)?.max_active_s === 'number' ? 50 : 10);
  const kindLabel = (k: string): string => types.find((t) => t.kind === k)?.label ?? k;
  let stepsError = $state<string | null>(null);
  /** The raw Steps JSON applies only once it parses to an array, so a typo never replaces the loop body. */
  function setStepsJson(raw: string): void {
    if (!raw.trim()) return void ((stepsError = null), set('steps', undefined));
    const res = safeJsonParseResult<unknown>(raw);
    if (!res.ok) {
      stepsError = res.error instanceof Error ? res.error.message : 'Invalid JSON';
      return;
    }
    if (!Array.isArray(res.value)) {
      stepsError = 'Steps must be a JSON array';
      return;
    }
    stepsError = null;
    set('steps', res.value);
  }
  function moveLoopStep(i: number, by: -1 | 1): void {
    const next = [...steps];
    [next[i], next[i + by]] = [next[i + by], next[i]];
    setLoopSteps(next);
  }
  const providers = $derived(agentProviders());
  const defProvider = $derived(defaultAgentProvider());
  function setLoopSteps(next: LoopStep[]): void {
    set('steps', next.length ? next : undefined);
  }
  function addLoopStep(): void {
    setLoopSteps([...steps, { kind: 'agent_prompt', name: '', params: {} }]);
  }
  function removeLoopStep(i: number): void {
    setLoopSteps(steps.filter((_, idx) => idx !== i));
  }
  function updateLoopStep(i: number, patch: Partial<LoopStep>): void {
    setLoopSteps(steps.map((s, idx) => (idx === i ? { ...s, ...patch } : s)));
  }
  function updateLoopStepParam(i: number, key: string, value: unknown): void {
    const step = steps[i];
    if (step) updateLoopStep(i, { params: withLoopStepParam(step, key, value) });
  }
  function updateLoopStepSummarizer(i: number, provider: string): void {
    const step = steps[i];
    if (step) updateLoopStep(i, { params: withLoopStepSummarizer(step, provider) });
  }
</script>

<label for="np-maxiter">Max iterations (1–{cap})</label>
<input
  id="np-maxiter"
  type="number"
  min="1"
  max={cap}
  value={paramNum(node, 'max_iterations', 3)}
  oninput={(e) => set('max_iterations', Number(e.currentTarget.value))}
/>
<label for="np-until">Until (expression, optional)</label>
<input dir="auto"
  id="np-until"
  type="text"
  placeholder="e.g. passed == true"
  value={paramStr(node, 'until')}
  oninput={(e) => set('until', e.currentTarget.value)}
/>
<!-- Structured sub-step editor: the loop body runs these in order
     each iteration. Agent sub-steps expose Provider + Model + Prompt
     directly (no more raw-JSON editing to set a provider). -->
<div class="rv-h np-sec">
  <span class="np-label">Steps — run in order each iteration</span>
  <button class="btn small ghost" type="button" onclick={addLoopStep}>
    <Icon name="plus" size={12} /> Add step
  </button>
</div>
{#if steps.length === 0}
  <p class="insp-note">No steps yet — add one (for example a review, then an agent step that fixes what it found).</p>
{/if}
{#each steps as step, i (i)}
  <div class="rv-row">
    <div class="rv-top">
      <select aria-label="Step kind"
        class="ls-kind"
        value={step.kind}
        onchange={(e) => updateLoopStep(i, { kind: e.currentTarget.value, params: { ...newStepParams(e.currentTarget.value), ...step.params } })}
      >
        {#each LOOP_STEP_KINDS as k (k)}<option value={k}>{kindLabel(k)}</option>{/each}
        {#if !LOOP_STEP_KINDS.includes(step.kind)}<option value={step.kind}>{kindLabel(step.kind)}</option>{/if}
      </select>
      <input dir="auto" aria-label="Step name"
        class="rv-lens"
        type="text"
        placeholder="name (e.g. fix)"
        value={step.name ?? ''}
        oninput={(e) => updateLoopStep(i, { name: e.currentTarget.value || undefined })}
      />
      <button class="ls-move" type="button" title="Move up" aria-label="Move step {i + 1} up" disabled={i === 0} onclick={() => moveLoopStep(i, -1)}>
        <Icon name="chevronUp" size={12} />
      </button>
      <button class="ls-move" type="button" title="Move down" aria-label="Move step {i + 1} down" disabled={i === steps.length - 1} onclick={() => moveLoopStep(i, 1)}>
        <Icon name="chevronDown" size={12} />
      </button>
      <button class="rv-del" type="button" title="Remove step" aria-label="Remove step" onclick={() => removeLoopStep(i)}>
        <Icon name="trash" size={12} />
      </button>
    </div>
    {#if LOOP_AGENT_KINDS.includes(step.kind)}
      <textarea dir="auto" aria-label="Step prompt"
        class="rv-instr np-prompt"
        rows="6"
        placeholder="prompt / instructions for this agent step"
        value={stepParam(step, 'prompt')}
        oninput={(e) => updateLoopStepParam(i, 'prompt', e.currentTarget.value)}
      ></textarea>
      <div class="ls-pm">
        <select aria-label="Step provider"
          class="ls-prov"
          value={stepParam(step, 'provider')}
          onchange={(e) => updateLoopStepParam(i, 'provider', e.currentTarget.value || undefined)}
        >
          <option value="">default ({defProvider})</option>
          {#each providers as pv (pv)}<option value={pv}>{providerName(pv)}</option>{/each}
        </select>
        <input dir="ltr" aria-label="Step model"
          class="ls-model"
          type="text"
          placeholder="model (optional)"
          value={stepParam(step, 'model')}
          oninput={(e) => updateLoopStepParam(i, 'model', e.currentTarget.value || undefined)}
        />
      </div>
    {:else if step.kind === 'review_run'}
      <input dir="auto" aria-label="Reviewer providers"
        class="rv-lens"
        type="text"
        placeholder="reviewer providers (comma-separated, e.g. claude, codex)"
        value={stepParamList(step, 'providers')}
        oninput={(e) => updateLoopStepParam(i, 'providers', e.currentTarget.value.split(',').map((s) => s.trim()).filter(Boolean))}
      />
      <input dir="auto" aria-label="Summarizer provider"
        class="rv-lens"
        type="text"
        placeholder="summarizer provider (optional)"
        value={stepSummarizer(step)}
        oninput={(e) => updateLoopStepSummarizer(i, e.currentTarget.value)}
      />
    {:else}
      <p class="insp-note">
        {kindLabel(step.kind)} takes no agent — edit its params in Advanced (JSON) below.
      </p>
    {/if}
    {#if THREAD_KINDS.includes(step.kind)}
      <ThreadAccess params={step.params} onchange={(mode) => updateLoopStepParam(i, 'access_mode', mode)} />
    {/if}
  </div>
{/each}
<label class="np-chk">
  <input
    type="checkbox"
    checked={paramBool(node, 'continue_on_error')}
    onchange={(e) => set('continue_on_error', e.currentTarget.checked)}
  /> Continue on step error
</label>
<details class="ls-advanced">
  <summary>Advanced — edit steps as raw JSON</summary>
  <JsonLabel forId="np-steps" label="Steps (JSON array)" onzoom={() => onzoom('steps', 'Steps (JSON array)')} />
  <textarea dir="ltr"
    id="np-steps"
    rows="5"
    placeholder={'[ { "kind": "agent_prompt", "params": {} } ]'}
    aria-invalid={stepsError ? 'true' : undefined}
    aria-describedby={stepsError ? 'np-steps-err' : undefined}
    value={paramJson(node, 'steps')}
    oninput={(e) => setStepsJson(e.currentTarget.value)}
  ></textarea>
  {#if stepsError}<p class="np-err" id="np-steps-err" use:announceShown={{ text: stepsError, assertive: true }}>Not applied: {stepsError}</p>{/if}
</details>

<style>
  .ls-move { background: none; border: none; color: var(--text-dim); cursor: pointer; padding: 2px; }
  .ls-move:hover:not(:disabled) { color: var(--text); }
  .ls-move:disabled { opacity: var(--disabled-opacity); cursor: default; }
  .np-err { margin: 0; font-size: var(--fs-xs); color: var(--danger); }
</style>
