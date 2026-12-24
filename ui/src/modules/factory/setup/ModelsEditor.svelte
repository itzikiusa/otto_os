<script lang="ts">
  // Models: every role with what it does, then the extra planners.
  import type { FlowPresetConfig, FlowRole, FlowRoleAssignment } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { getPath, ROLE_INFO, sameValue } from '../flowFields';
  import { roleLabel } from '../flows/flowProviders';
  import ModelPick from './ModelPick.svelte';

  interface Props {
    config: FlowPresetConfig;
    base: FlowPresetConfig;
    /** A flow everyone uses names no person's account. */
    shared?: boolean;
    disabled?: boolean;
    onchange: (path: string, value: unknown) => void;
  }
  let { config, base, shared = false, disabled = false, onchange }: Props = $props();
  const MAX = 16;
  const EMPTY: FlowRoleAssignment = { provider: null, model: null, effort: null, account_id: null };
  const several = $derived(config.steps.filter((s) => s.enabled && s.multi_model));

  const fallback = (role: FlowRole): string => {
    // These run on another role's pick when they have none of their own.
    if (role === 'collector') return 'a lighter model of the Lead’s agent';
    const s = role === 'verifier' ? config.roles.skeptic : role === 'scanner' ? config.roles.planner : null;
    return s?.provider || s?.model ? `same as ${role === 'verifier' ? 'Skeptic' : 'Lead'}, ${roleLabel(s)}` : roleLabel(null);
  };
  function forAll(): void {
    const first = config.roles.planner ?? EMPTY;
    for (const { role } of ROLE_INFO) onchange(`roles.${role}`, { ...first });
  }
</script>

<div class="me" data-testid="flow-edit-roles">
  {#each ROLE_INFO as r (r.role)}
    {@const v = config.roles[r.role]}
    {@const changed = !sameValue({ ...EMPTY, ...v }, { ...EMPTY, ...(getPath(base, `roles.${r.role}`) as FlowRoleAssignment | undefined) })}
    <div class="me-row" data-field="roles.{r.role}">
      <div class="me-text">
        <h4>{r.label}</h4>
        <p>{r.hint}</p>
        {#if changed}
          <p class="me-changed">Changed from {roleLabel(base.roles[r.role])} <button type="button" {disabled} aria-label="Reset {r.label}" data-testid="reset-roles.{r.role}" onclick={() => onchange(`roles.${r.role}`, { ...EMPTY, ...base.roles[r.role] })}>Reset</button></p>
        {/if}
      </div>
      <div class="me-pick">
        <ModelPick label={r.label} value={v} fallback={fallback(r.role)} {shared} {disabled} testid="flow-role-{r.role}" onchange={(x) => onchange(`roles.${r.role}`, x)} />
        {#if r.role === 'planner' && v?.provider}<button type="button" class="btn small ghost" {disabled} onclick={forAll}>Use this for every role</button>{/if}
      </div>
    </div>
  {/each}
</div>

<section class="me-extra">
  <h3>Extra planners</h3>
  <p>
    They plan side by side with the planner and the lead merges the results.
    {#if several.length}Used by {several.map((s) => s.title).join(' and ')}.{:else}No step uses several planners now: turn it on for a step on the Steps tab.{/if}
  </p>
  {#each config.extra_planners as p, i (i)}
    <div class="me-planner">
      <ModelPick label="Extra planner {i + 1}" value={p} fallback={roleLabel(null)} {shared} {disabled} testid="extra-planner-{i}" onchange={(x) => onchange('extra_planners', config.extra_planners.map((y, j) => (j === i ? x : y)))} />
      <button type="button" class="icon-btn" {disabled} aria-label="Remove extra planner {i + 1}" title="Remove" onclick={() => onchange('extra_planners', config.extra_planners.filter((_, j) => j !== i))}><Icon name="trash" size={14} /></button>
    </div>
  {/each}
  <div class="me-add">
    <button type="button" class="btn small" disabled={disabled || config.extra_planners.length >= MAX} data-testid="extra-planner-add" onclick={() => onchange('extra_planners', [...config.extra_planners, { ...EMPTY }])}><Icon name="plus" size={12} />Add planner</button>
    {#if !sameValue(config.extra_planners, base.extra_planners)}<button type="button" class="btn small ghost" {disabled} onclick={() => onchange('extra_planners', base.extra_planners)}>Reset</button>{/if}
  </div>
</section>

<style>
  .me-row {
    display: grid;
    grid-template-columns: minmax(140px, 0.7fr) minmax(0, 1.6fr);
    gap: var(--sp-3) var(--sp-6);
    align-items: start;
    padding-block: var(--sp-5);
    border-block-start: 1px solid var(--separator);
  }
  .me-row:first-child {
    border-block-start: 0;
  }
  .me-pick {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: var(--sp-2);
    min-inline-size: 0;
  }
  .me-pick :global(.btn) {
    align-self: flex-start;
  }
  h3,
  h4 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 500;
  }
  p {
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .me-changed {
    color: var(--accent-text);
  }
  .me-changed button {
    border: 0;
    padding: 0 var(--sp-1);
    background: transparent;
    color: inherit;
    font: inherit;
    text-decoration: underline;
    cursor: pointer;
  }
  .me-extra {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding-block-start: var(--sp-6);
    border-block-start: 1px solid var(--separator);
  }
  .me-planner,
  .me-add {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
  }
  .me-planner > :global(.mp) {
    flex: 1;
  }
  @container cfg (max-width: 560px) {
    .me-row {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
