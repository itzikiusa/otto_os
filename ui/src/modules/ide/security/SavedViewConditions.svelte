<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import type { SecurityFinding } from '../../../lib/api/types';
  import { pathLabels, producerName, repositoryName, type MetadataKey, type MetadataFilters } from './savedViewFilters';
  import { reviewLabels, type ReviewRule } from './reviewRules';

  let { findings, draft = $bindable() }: {
    findings: readonly SecurityFinding[];
    draft: ReviewRule;
  } = $props();

  const producers = $derived([...new Set(findings.map(producerName).filter(Boolean))].sort());
  const roots = $derived.by(() => {
    const counts = new Map<string, number>();
    for (const root of new Set(findings.map(row => row.root))) {
      const name = repositoryName(root);
      if (name) counts.set(name, (counts.get(name) ?? 0) + 1);
    }
    return counts;
  });
  const repositories = $derived([...roots.keys()].sort());
  const copies = $derived(roots.get(draft.metadata?.repository || '') ?? 0);

  const duplicateNotice = $derived('This name matches ' + copies + ' repositories in this report. Use Filters → Repository to choose one.');

  function change(key: MetadataKey, raw: string) {
    const next: MetadataFilters = { ...draft.metadata };
    const value = raw.trim();
    if (value) next[key] = value;
    else delete next[key];
    if (Object.keys(next).length) draft.metadata = next;
    else delete draft.metadata;
  }
  function changeReview(value: string) {
    if (Object.hasOwn(reviewLabels, value)) draft.reviewFilter = value as keyof typeof reviewLabels;
    else delete draft.reviewFilter;
  }
</script>

<div class="view-conditions">
  <label>Producer
    <select value={draft.metadata?.producer ?? ''} onchange={event => change('producer', event.currentTarget.value)}>
      <option value="">Any producer</option>
      {#if draft.metadata?.producer && !producers.includes(draft.metadata.producer)}
        <option value={draft.metadata.producer}>{draft.metadata.producer} (missing)</option>
      {/if}
      {#each producers as name (name)}<option value={name}>{name}</option>{/each}
    </select>
  </label>
  <label>Repository name
    <select value={draft.metadata?.repository ?? ''} onchange={event => change('repository', event.currentTarget.value)}>
      <option value="">Any repository</option>
      {#if draft.metadata?.repository && !roots.has(draft.metadata.repository)}
        <option value={draft.metadata.repository}>{draft.metadata.repository} (missing)</option>
      {/if}
      {#each repositories as name (name)}<option value={name}>{name}</option>{/each}
    </select>
  </label>
  <label>Path context
    <select value={draft.metadata?.context ?? ''} onchange={event => change('context', event.currentTarget.value)}>
      <option value="">Any path</option>
      {#each Object.entries(pathLabels) as [key, label] (key)}<option value={key}>{label}</option>{/each}
    </select>
  </label>
  <label>Review state
    <select value={draft.reviewFilter ?? ''} onchange={event => changeReview(event.currentTarget.value)}>
      <option value="">Open only</option>
      {#each Object.entries(reviewLabels) as [key, label] (key)}<option value={key}>{label}</option>{/each}
    </select>
  </label>
  <label>Package name
    <input class="input" dir="auto" placeholder="Exact package" maxlength="256" value={draft.metadata?.packageName ?? ''}
      oninput={event => change('packageName', event.currentTarget.value)} />
  </label>
  <label>Exact identifier
    <input class="input" dir="auto" placeholder="Rule, CVE or CWE ID" maxlength="256" value={draft.metadata?.identifier ?? ''}
      oninput={event => change('identifier', event.currentTarget.value)} />
  </label>
</div>
{#if copies > 1}
  <p class="duplicate" use:announceShown={duplicateNotice}>{duplicateNotice}</p>
{/if}
<p>Names and IDs match exactly, including case. Test paths use file and folder names. Reports don’t include an owner field.</p>

<style>
  .view-conditions { display: grid; gap: var(--sp-4); grid-template-columns: repeat(auto-fit, minmax(min(100%, 180px), 1fr)); margin-block: var(--sp-3); }
  label { display: grid; min-inline-size: 0; gap: var(--sp-2); }
  select, input { min-inline-size: 0; inline-size: 100%; font-size: var(--fs-s); }
  select { padding: var(--sp-3); background: var(--surface-2); color: var(--text); border: 1px solid var(--control-border); border-radius: var(--radius-s); }
  p { margin-block: var(--sp-3); }
  .duplicate { color: var(--warning); }
  @container security (max-width: 640px) {
    input, select { min-block-size: var(--hit-min); font-size: max(1rem, var(--fs-m)); }
  }
</style>
