<script lang="ts">
  import { tick } from 'svelte';
  import type { McpOttoToolInfo } from '../../lib/api/types';
  import { fuzzyScoreLower } from '../../lib/commandSearch';
  import { confirmer } from '../../lib/confirm.svelte';

  let { operations, disabled, save, native = false }: {
    native?: boolean;
    operations: McpOttoToolInfo[];
    disabled: boolean;
    save: (names: string[]) => Promise<boolean>;
  } = $props();

  let query = $state('');
  let debouncedQuery = $state('');
  let enabledOnly = $state(false);
  let expanded = $state(false);
  $effect(() => {
    const q = query;
    if (!q.trim()) {
      debouncedQuery = '';
      return;
    }
    const timer = setTimeout(() => { debouncedQuery = q; }, 120);
    return () => clearTimeout(timer);
  });
  const indexed = $derived(operations.map((op) => ({
    op,
    nameLower: op.name.toLowerCase(),
    descLower: op.description.toLowerCase(),
  })));
  const enabled = $derived(operations.filter(op => op.enabled));
  const alternatives = $derived(
    debouncedQuery
      .toLowerCase()
      .split('|')
      .map(q => q.trim())
      .filter(Boolean)
      .map(q => q.split(/\s+/)),
  );
  const matches = $derived.by(() => {
    if (!alternatives.length) return enabledOnly ? enabled : operations;
    const scored: { op: McpOttoToolInfo; score: number }[] = [];
    for (const item of indexed) {
      if (enabledOnly && !item.op.enabled) continue;
      let best = -Infinity;
      for (const terms of alternatives) {
        let score = 0;
        for (const term of terms) {
          const dScore = fuzzyScoreLower(term, item.descLower);
          const nScore = fuzzyScoreLower(term, item.nameLower);
          const hit = Math.max(dScore ?? -Infinity, nScore ?? -Infinity);
          if (!Number.isFinite(hit)) {
            score = -Infinity;
            break;
          }
          score += hit;
        }
        if (score > best) best = score;
      }
      if (Number.isFinite(best)) scored.push({ op: item.op, score: best });
    }
    scored.sort((a, b) => b.score - a.score);
    return scored.map(({ op }) => op);
  });
  let count = $state(25);
  let searchField = $state<HTMLInputElement>();
  export async function reveal(name: string) {
    expanded = true;
    enabledOnly = false;
    query = name;
    debouncedQuery = name;
    count = 25;
    await tick();
    searchField?.focus({ preventScroll: true });
    searchField?.scrollIntoView({ block: 'center' });
  }


  async function toggle(op: McpOttoToolInfo, input: HTMLInputElement) {
    input.checked = op.enabled;
    if (!op.enabled && !await confirmer.ask(
      native ? `Allow new Code Mode calls to ${op.name} across workspaces?` :
      `Allow Code Mode clients to request ${op.description} across Otto? Each call still needs a person’s approval and the caller’s own permissions.`,
      { title: 'Enable API operation?', confirmLabel: 'Enable' },
    )) return;
    const names = new Set(enabled.map(o => o.name));
    if (op.enabled) names.delete(op.name);
    else names.add(op.name);
    await save([...names]);
  }
</script>

<details bind:open={expanded}>
  <summary>Code Mode · {native ? 'Session tools' : 'REST API'} <span class="muted small">{enabled.length} of {operations.length} on</span></summary>
  {#if expanded}
    {#if native}
      <p class="muted small">Session-only tools across all workspaces. Changes and agent actions require approval. Classic sessions keep their existing permissions.</p>
    {:else}
    <p class="muted small">Additional operations for v2 across all workspaces. Each call needs approval, including reads. External MCP tokens must name the operation explicitly and have no workspace pin.</p>
    {/if}
    <div class="controls">
      <input bind:this={searchField} dir="ltr" class="input" type="search" aria-label={native ? 'Search session tools' : 'Search REST operations'} placeholder="Search names or descriptions, use | for alternatives" bind:value={query} oninput={() => count = 25} />
      <label><input type="checkbox" bind:checked={enabledOnly} onchange={() => count = 25} aria-label={native ? 'Enabled session tools only' : 'Enabled REST operations only'} /> Enabled only</label>
    </div>
    <div class="operations">
      {#each matches.slice(0, count) as op (op.name)}
        <label>
          <input type="checkbox" aria-label={'Allow ' + op.description} checked={op.enabled} {disabled} onchange={e => void toggle(op, e.currentTarget)} />
          <span><code dir="ltr">{op.description}{native && op.mutating ? ' · Requires approval' : ''}</code><small class="muted" dir="ltr">{op.name}</small></span>
        </label>
      {:else}
        <p class="muted small">No operations match these filters.</p>
      {/each}
      {#if matches.length > count}
        <button class="btn small" onclick={() => count += 25}>Show more ({matches.length - count} left)</button>
      {/if}
    </div>
  {/if}
</details>

<style>
  details { padding: var(--sp-4) var(--sp-5); }
  summary { font-weight: 600; cursor: pointer; line-height: 2; }
  summary span { margin-inline-start: var(--sp-4); font-weight: 400; }
  .controls, label { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .controls input[type="search"] { flex: 1 1 220px; min-inline-size: 0; }
  .operations { overflow-y: auto; max-block-size: min(45vh, 400px); margin-block-start: 8px; }
  label { min-block-size: 40px; }
  .operations label { padding-block: 6px; border-block-start: 1px solid var(--border); flex-wrap: nowrap; }
  .operations span { min-inline-size: 0; overflow-wrap: anywhere; }
  code, small { display: block; font-size: var(--fs-s); white-space: normal; }
</style>
