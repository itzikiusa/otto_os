<script lang="ts">
  // The full editor of a flow's settings, one tab per group. Used by the
  // Flows page (a saved flow) and by "Customize…" (one work item only): both
  // hand in `config` and take each change back; `base` is what a Reset
  // returns to and what "Changed" is measured against.
  import type { FlowPresetConfig, SecurityRunConfig } from '../../../lib/api/types';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { changedPaths, FIELD_GROUPS, groupOf, sectionsOf, sameValue, type FieldGroup } from '../flowFields';
  import SecurityReviewSetup from '../flows/SecurityReviewSetup.svelte';
  import { setupSummary } from '../flows/securityReview';
  import { checkFormPending, type CheckForm } from './checkDraft';
  import ChecksEditor from './ChecksEditor.svelte';
  import ChipList from './ChipList.svelte';
  import FlowFieldRow from './FlowFieldRow.svelte';
  import ModelsEditor from './ModelsEditor.svelte';
  import SkillsField from './SkillsField.svelte';
  import StepsEditor from './StepsEditor.svelte';

  interface Props {
    config: FlowPresetConfig;
    base: FlowPresetConfig;
    workspaceId: string;
    /** For one work item: depth is chosen on the item, not here. */
    forItem?: boolean;
    disabled?: boolean;
    tab?: FieldGroup;
    /** The check being typed; the caller saves it with the rest. */
    checkForm?: CheckForm | null;
    onchange: (path: string, value: unknown) => void;
  }
  let { config, base, workspaceId, forItem = false, disabled = false, tab = $bindable('steps'), checkForm = $bindable(null), onchange }: Props = $props();
  const uid = $props.id();

  const LENSES = ['correctness', 'security', 'performance', 'architecture', 'tests', 'usability', 'accessibility', 'maintainability'];
  const changed = $derived(changedPaths(base, config));
  const tabs = $derived(
    FIELD_GROUPS.map((g) => {
      const n = changed.filter((p) => groupOf(p) === g.id).length + (g.id === 'checks' && !changed.includes('checks') && checkFormPending(checkForm, config.checks) ? 1 : 0);
      return { id: g.id, label: g.label, count: n || undefined, title: n ? `${n} changed` : undefined, testid: `flow-tab-${g.id}` };
    }),
  );
  const isChanged = (key: string): boolean => changed.includes(key);
  /** Security targets matter only to a flow with the security scan. */
  const security = $derived(config.steps.some((s) => s.key === 'security_scan') || !!config.security);
  const sections = $derived(
    sectionsOf(tab)
      .map((s) => ({ ...s, fields: s.fields.filter((f) => !(forItem && f.key === 'depth')) }))
      .filter((s) => s.title !== 'Security review' || security),
  );
  let settingUp = $state(false);
</script>

{#snippet reset(key: string, name: string)}
  {#if isChanged(key)}
    <p class="cfg-changed">Changed <button type="button" {disabled} aria-label="Reset {name}" data-testid="reset-{key}" onclick={() => { if (key === 'checks') checkForm = null; onchange(key, (base as unknown as Record<string, unknown>)[key] ?? null); }}>Reset</button></p>
  {/if}
{/snippet}

<div class="cfg" data-testid="flow-config-editor">
  <div class="cfg-tabs">
    <Tabs {tabs} value={tab} onchange={(t) => (tab = t)} label="Flow settings" idBase={uid} size="s" />
  </div>
  <div class="cfg-body" role="tabpanel" id="{uid}-panel-{tab}" aria-labelledby="{uid}-tab-{tab}">
    {#if tab === 'steps'}
      <StepsEditor {config} {base} {disabled} {onchange} />
    {:else if tab === 'models'}
      <ModelsEditor {config} {base} shared={!forItem} {disabled} {onchange} />
    {:else if tab === 'instructions'}
      <div class="field"><span class="field-label">Skills every task uses</span>
        <SkillsField values={config.skills} {disabled} testid="flow-edit-skills" onchange={(v) => onchange('skills', v)} />
        {@render reset('skills', 'skills')}</div>
      <div class="field"><label for="{uid}-i">Instructions for every agent</label>
        <textarea id="{uid}-i" class="input grow" style:--min-rows={8} style:--max-rows={24} dir="auto" {disabled} placeholder="House rules, commands to run, things to leave alone" value={config.instructions} data-testid="flow-edit-instructions" oninput={(e) => onchange('instructions', e.currentTarget.value)}></textarea>
        {@render reset('instructions', 'instructions')}</div>
    {:else}
      {#if tab === 'limits' && forItem}<p class="cfg-note">Depth is set on the work item: Quick only lowers these numbers, Deep only raises them, and each fills in the budgets left empty here.</p>{/if}
      {#if tab === 'checks'}
        <section>
          <h3 class="section-title">Checks every run starts with</h3>
          <p class="cfg-note">The plan links each to its tasks, and may set one aside with a reason.</p>
          <ChecksEditor checks={config.checks} bind:form={checkForm} {disabled} onchange={(v) => onchange('checks', v)} />
          {@render reset('checks', 'checks')}
        </section>
      {/if}
      {#each sections as s, i (`${tab}-${i}`)}
        <section>
          <h3 class="section-title">{s.title}</h3>
          {#each s.fields as f (f.key)}
            {#if f.key === 'review_lenses'}
              <div class="cfg-wide" data-field="review_lenses">
                <span class="cfg-label">{f.label}</span>
                <p class="cfg-note">{f.hint} Fewer lenses are faster and cost less.</p>
                <ChipList values={config.review_lenses} label="Review lenses" placeholder="Add your own, like api-design" suggestions={LENSES} clean={(v) => v.trim().toLowerCase()}
                  check={(v) => (/^[a-z0-9_-]{1,80}$/.test(v) ? (config.review_lenses.length >= 32 ? 'A flow holds at most 32 lenses.' : null) : 'Use lowercase letters, digits, - and _.')} {disabled} onchange={(v) => onchange('review_lenses', v)} />
                {@render reset('review_lenses', 'review lenses')}
              </div>
            {:else if f.key === 'security'}
              <div class="cfg-wide cfg-line" data-field="security">
                <div><span class="cfg-label">{f.label}</span><p class="cfg-note">{setupSummary(config.security)}</p>{@render reset('security', 'security targets')}</div>
                <button type="button" class="btn small" {disabled} onclick={() => (settingUp = true)}>Set up…</button>
              </div>
            {:else}
              <FlowFieldRow field={f} {config} {base} {disabled} {onchange} />
            {/if}
          {/each}
        </section>
      {/each}
    {/if}
  </div>
</div>

{#if settingUp}
  <SecurityReviewSetup {workspaceId} doneLabel="Use this set-up" onclose={() => (settingUp = false)} onstart={(cfg: SecurityRunConfig) => { settingUp = false; if (!sameValue(cfg, config.security)) onchange('security', cfg); }} />
{/if}

<style>
  .cfg {
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
    container: cfg / inline-size;
  }
  .cfg-tabs {
    position: sticky;
    inset-block-start: 0;
    z-index: var(--z-sticky);
    background: var(--cfg-bg, var(--bg));
    border-block-end: 1px solid var(--separator);
    overflow-x: auto;
  }
  .cfg-body {
    padding-block: var(--sp-5) var(--sp-7);
  }
  .section-title {
    margin-block: var(--sp-6) var(--sp-4);
  }
  section:first-child > .section-title {
    margin-block-start: var(--sp-2);
  }
  .cfg-wide {
    padding-block: var(--sp-5);
    border-block-start: 1px solid var(--separator);
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .cfg-line {
    flex-direction: row;
    align-items: center;
    justify-content: space-between;
  }
  .cfg-label {
    font-size: var(--fs-m);
    font-weight: 500;
  }
  .cfg-note {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .cfg-changed {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--accent-text);
  }
  .cfg-changed button {
    border: 0;
    padding: 0 var(--sp-1);
    background: transparent;
    color: inherit;
    font: inherit;
    text-decoration: underline;
    cursor: pointer;
  }
  @media (max-width: 1024px) {
    .cfg :global(textarea.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
