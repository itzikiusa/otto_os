<script module lang="ts">
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  const Preview = lazyComponent(() => import('./PolicyPreview.svelte'));
  const Versions = lazyComponent(() => import('./SavedViewVersions.svelte'));
</script>

<script lang="ts">
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import SavedViewConditions from './SavedViewConditions.svelte';
  import type { reviewState } from './securityReportActions';
  import { tick, untrack } from 'svelte';
  import type { SecurityFinding, SecuritySeverity, SecurityScanSummary } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { downloadJson } from '../../../lib/components/exporters';
  import { toasts } from '../../../lib/toast.svelte';
  import { CHECK_LABELS, SEVERITY_ORDER, severityLabel, reachLabels, type SecurityFilterState } from './securityViewModel';
  import {
    newReviewRule, describeRule, ruleError, ruleFilters, isRuleActive, previewMatches, previewText,
    readRules, writeRules, relevanceLabels, reviewRuleFile, previewRuleImport, type ReviewRule,
  } from './reviewRules';

  let previewPolicy = $state(false);
  let versions = $state(false);
  let { projectId, scanId, reports, findings, reviews, hidden, filters, onApply }: {
    scanId: string;
    reports: SecurityScanSummary[];
    projectId: string;
    findings: readonly SecurityFinding[];
    reviews: ReturnType<typeof reviewState>;
    hidden: readonly SecuritySeverity[];
    filters: SecurityFilterState;
    onApply: (filters?: SecurityFilterState) => void;
  } = $props();

  let expanded = $state(false);
  let rules = $state.raw(untrack(() => readRules(projectId)));
  let chosen = $state.raw<ReviewRule | null>(null);
  let draft = $state<ReviewRule | null>(null);
  let advanced = $state(false);
  let editing = $state.raw<ReviewRule | null>(null);
  let nameField = $state<HTMLInputElement>();
  let addButton = $state<HTMLButtonElement>();
  let importButton = $state<HTMLButtonElement>();
  let fileInput = $state<HTMLInputElement>();
  let cancelButton = $state<HTMLButtonElement>();
  let importing = $state(false);
  let incoming = $state.raw<ReturnType<typeof previewRuleImport> | null>(null);
  let saveError = $state('');
  const name = $derived(draft ? draft.name.trim() || describeRule(draft) : '');
  const invalid = $derived(draft ? ruleError(draft) || (rules.some(rule =>
    rule !== editing && rule.name.toLowerCase() === name.toLowerCase()) ? 'Choose a different name for this view.' : '') : '');
  // Avoid walking a large report on every keystroke in the main search.
  const counts = $derived(expanded && !draft && !incoming ? rules.map(rule => previewText(rule, previewMatches(rule, findings, reviews, hidden))) : []);
  const preview = $derived(draft && !invalid ? previewMatches(draft, findings, reviews, hidden) : null);
  $effect(() => { if (chosen && !isRuleActive(chosen, filters)) chosen = null; });

  function apply(rule: ReviewRule | null) {
    chosen = rule;
    onApply(rule ? ruleFilters(rule) : undefined);
  }
  async function edit(rule: ReviewRule | null, duplicate = false) {
    editing = duplicate ? null : rule;
    draft = rule ? { ...rule, name: duplicate ? 'Copy of ' + rule.name : rule.name } : newReviewRule();
    advanced = !!(rule?.metadata || rule?.reviewFilter);
    saveError = '';
    await tick();
    nameField?.focus();
  }
  async function closeEditor() {
    draft = null;
    editing = null;
    saveError = '';
    await tick();
    addButton?.focus();
  }
  function persist(next: ReviewRule[]) {
    // Never overwrite another window's changes while a preview was open.
    if (JSON.stringify(reviewRuleFile(readRules(projectId))) !== JSON.stringify(reviewRuleFile(rules))) {
      saveError = 'Saved views changed in another window. Reopen Security and try again.';
      return false;
    }
    if (!writeRules(projectId, next)) {
      saveError = 'Couldn’t save views on this device. Check local storage and try again.';
      return false;
    }
    saveError = '';
    rules = next;
    return true;
  }
  function restore(next: ReviewRule[]) {
    if (!persist(next)) return saveError;
    // Keep the current display filters, but drop the old saved-view badge.
    chosen = null;
    return '';
  }
  let mutatingRule = false;
  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!draft || invalid || mutatingRule) return;
    mutatingRule = true;
    try {
      const rule = { ...draft, name };
      if (editing && !await confirmer.ask(`Replace “${editing.name}” with the new conditions for this project?`, {
        title: 'Update saved view?', confirmLabel: 'Save',
      })) return;
      if (!persist(editing ? rules.map(old => old === editing ? rule : old) : [...rules, rule])) return;
      if (editing && chosen === editing) apply(isHidden(rule) ? null : rule);
      await closeEditor();
      toasts.success('View saved');
    } finally {
      mutatingRule = false;
    }
  }
  async function remove(rule: ReviewRule) {
    if (mutatingRule) return;
    mutatingRule = true;
    try {
      if (!await confirmer.ask(`Delete “${rule.name}” from this project on this device? Findings and decisions will stay unchanged.`, {
        title: 'Delete saved view?', confirmLabel: 'Delete', danger: true,
      })) return;
      if (!persist(rules.filter(item => item !== rule))) return;
      if (chosen === rule) apply(null);
      addButton?.focus();
    } finally {
      mutatingRule = false;
    }
  }
  function isHidden(rule: ReviewRule) {
    return rule.severity !== 'all' && hidden.includes(rule.severity);
  }
  async function exportViews() {
    const file = reviewRuleFile(rules);
    if (file.version === 2 && !await confirmer.ask(
      'This local JSON file includes view names and any selected producer, repository, package and identifier. Review it before sharing.',
      { title: 'Export saved views?', confirmLabel: 'Export', danger: false },
    )) return;
    downloadJson(file, 'otto-review-rules.json');
  }
  async function chooseFile(input: HTMLInputElement) {
    const file = input.files?.[0];
    input.value = '';
    if (!file || importing) return;
    importing = true;
    saveError = '';
    try {
      const text = await file.text();
      if (!input.isConnected) return;
      incoming = previewRuleImport(text, rules);
      await tick();
      cancelButton?.focus();
    } catch (error) {
      saveError = error instanceof Error && !(error instanceof DOMException)
        ? error.message : 'Couldn’t read this file. Choose another saved views export.';
    } finally {
      importing = false;
    }
  }
  async function finishImport(add: boolean) {
    if (!incoming) return;
    if (add) {
      if (!incoming.additions.length || !persist([...rules, ...incoming.additions])) return;
      toasts.success('Views imported');
    }
    incoming = null;
    saveError = '';
    await tick();
    importButton?.focus();
  }
</script>

<details class="review-rules" data-testid="security-review-rules" bind:open={expanded}>
  <summary>Saved views{chosen ? ` · ${chosen.name}` : rules.length ? ` (${rules.length})` : ''}</summary>
  <p>Save a view of this project’s report on this device. A view changes only the displayed rows.
    CI policies evaluate exported totals. Producers supply detection rules separately.</p>
  {#if incoming}
    <section aria-label="Saved view import preview">
      <strong>{incoming.additions.length} new · {incoming.rows.length - incoming.additions.length} skipped</strong>
      <p>Existing views stay unchanged.{incoming.hasConflicts ? ' Rename conflicting views before importing them.' : ''}</p>
      <ul class="rule-preview">
        {#each incoming.rows as item, i (i)}
          <li>
            <span class="rule-name"><strong dir="auto">{item.rule.name}</strong>{describeRule(item.rule)}</span>
            <span>{item.label}</span>
          </li>
        {/each}
      </ul>
      <div class="rule-actions">
        <button type="button" class="btn small ghost" bind:this={cancelButton} onclick={() => finishImport(false)}>Cancel</button>
        <button type="button" class="btn small" disabled={!incoming.additions.length} onclick={() => finishImport(true)}>Add new views</button>
      </div>
    </section>
  {:else if draft}
    <form onsubmit={save}>
      <div class="conditions">
        <label>View name
          <input class="input" bind:this={nameField} dir="auto" bind:value={draft.name} placeholder={describeRule(draft) || 'Optional'} />
        </label>
        <label>View severity
          <select bind:value={draft.severity}>
            <option value="all">Any severity</option>
            {#each SEVERITY_ORDER as level (level)}<option value={level}>{severityLabel(level)}</option>{/each}
          </select>
        </label>
        <label>View category
          <select bind:value={draft.checkFilter}>
            <option value="all">Any category</option>
            {#each Object.entries(CHECK_LABELS) as [key, label] (key)}<option value={key}>{label}</option>{/each}
          </select>
        </label>
        <label>View relevance
          <select bind:value={draft.relevanceFilter}>
            {#each Object.entries(relevanceLabels) as [key, label] (key)}<option value={key}>{label}</option>{/each}
          </select>
        </label>
        <label>View evidence
          <select bind:value={draft.reachFilter}>
            {#each Object.entries(reachLabels) as [key, label] (key)}<option value={key}>{label}</option>{/each}
          </select>
        </label>
      </div>
      <div class="rule-actions">
        <button type="button" class="btn small ghost" aria-expanded={advanced} onclick={() => advanced = !advanced}>
          {advanced ? 'Fewer conditions' : 'More conditions'}
        </button>
        <span>Preview includes all pages</span>
      </div>
      {#if advanced}
        <SavedViewConditions {findings} bind:draft />
      {:else if draft.metadata || draft.reviewFilter}
        <p>{describeRule(draft)}</p>
      {/if}
      <div class="rule-actions">
        <span role="status" dir="auto">{invalid || (preview && previewText(draft, preview))}</span>
        <button type="button" class="btn small ghost" onclick={closeEditor}>Cancel</button>
        <button type="submit" class="btn small" disabled={!!invalid}>Save view</button>
      </div>
    </form>
  {:else}
    {#if expanded && rules.length}
      <ul aria-label="Saved views">
        {#each rules as rule, i (rule.name)}
          {@const active = chosen === rule}
          <li>
            <span class="rule-name">
              <strong dir="auto">{rule.name}</strong>
              {#if rule.name !== describeRule(rule)}<span>{describeRule(rule)}</span>{/if}
            </span>
            <span dir="auto">{counts[i]}{isHidden(rule) ? ' · Hidden in Filters' : ''}</span>
            <button type="button" class="btn small" aria-label={active ? 'Clear view' : `Show ${rule.name}`}
              disabled={isHidden(rule)} onclick={() => apply(active ? null : rule)}>{active ? 'Clear view' : 'Show'}</button>
            <button type="button" class="btn small ghost" disabled={importing} aria-label={`Edit ${rule.name}`} onclick={() => edit(rule)}>Edit</button>
            <button type="button" class="btn small ghost" disabled={importing} aria-label={`Duplicate ${rule.name}`} onclick={() => edit(rule, true)}>Duplicate</button>
            <button type="button" class="btn small ghost" disabled={importing} aria-label={`Delete ${rule.name}`} onclick={() => remove(rule)}>Delete</button>
          </li>
        {/each}
      </ul>
    {/if}
    <div class="rule-actions">
      <button type="button" bind:this={addButton} class="btn small" disabled={importing} onclick={() => edit(null)}>New view</button>
      <input type="file" hidden accept=".json,application/json" bind:this={fileInput} aria-label="Saved views JSON"
        onchange={event => chooseFile(event.currentTarget)} />
      <button type="button" class="btn small ghost" dir="auto" bind:this={importButton} disabled={importing}
        onclick={() => fileInput?.click()}>{importing ? 'Reading…' : 'Import views…'}</button>
      {#if rules.length}
        <button type="button" class="btn small ghost"
          onclick={exportViews}>Export views</button>
      {/if}
      <button type="button" class="btn small ghost" disabled={importing} onclick={() => versions = true}>Versions…</button>
      <button type="button" class="btn small ghost" onclick={() => previewPolicy = true}>Compare CI policies…</button>
    </div>
  {/if}
  <span class="rule-error" role="alert">{saveError}</span>
</details>
{#if versions}
  {#key projectId + '/' + scanId}
    <LazyMount lazy={Versions} what="saved view versions" quiet onerror={() => versions = false}
      props={{ projectId, rules, findings, reviews, hidden, restore, onclose: () => versions = false }} />
  {/key}
{/if}
{#if previewPolicy}
  {#key projectId + '/' + scanId}
    <LazyMount lazy={Preview} what="policy preview" quiet onerror={() => previewPolicy = false}
      props={{ projectId, scanId, reports, onclose: () => previewPolicy = false }} />
  {/key}
{/if}

<style>
  .review-rules { font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  summary { cursor: pointer; color: var(--text); font-weight: 500; }
  p { margin-block: var(--sp-3); }
  ul { list-style: none; margin: 0 0 var(--sp-3); padding: 0; }
  .rule-preview { max-block-size: 35vh; overflow-y: auto; }
  li, .rule-actions { display: flex; align-items: center; gap: var(--sp-3); flex-wrap: wrap; padding-block: var(--sp-3); }
  li { border-block-end: 1px solid var(--border); }
  .rule-name, .rule-actions span { flex: 1 1 180px; min-inline-size: 0; }
  strong { display: block; color: var(--text); }
  .conditions { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)) minmax(220px, 1.25fr); gap: var(--sp-4); }
  label { display: grid; min-inline-size: 0; gap: var(--sp-2); }
  select, input { min-inline-size: 0; inline-size: 100%; font-size: var(--fs-s); }
  select { padding: var(--sp-3); background: var(--surface-2); color: var(--text); border: 1px solid var(--control-border); border-radius: var(--radius-s); }
  .rule-error { color: var(--danger); }
  @container security (max-width: 1024px) {
    .conditions { grid-template-columns: repeat(3, minmax(0, 1fr)); }
    .conditions label:last-child { grid-column: span 2; }
  }
  @container security (max-width: 640px) {
    .conditions { grid-template-columns: repeat(auto-fit, minmax(min(100%, 154px), 1fr)); }
    .conditions label:last-child { grid-column: 1 / -1; }
    .rule-name { flex-basis: 100%; }
    button, summary, input, select { min-block-size: var(--hit-min); }
    input, select { font-size: max(1rem, var(--fs-m)); }
  }
</style>
