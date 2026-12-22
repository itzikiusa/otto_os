<script lang="ts">
  // A new flow starts as a copy: this asks of which. Otto's own flows and the
  // person's, each with what it does and its size. (An empty flow is not on
  // offer: a flow needs at least one step to run.)
  import type { FlowPreset } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { presetIcon, presetSummary } from '../flows/flowModel';
  import { flowRows } from './pickerModel';

  let { presets, onpick, oncancel }: { presets: readonly FlowPreset[]; onpick: (p: FlowPreset) => void; oncancel: () => void } = $props();
  const uid = $props.id();
  let q = $state('');
  let box = $state<HTMLInputElement>();
  $effect(() => box?.focus({ preventScroll: true }));
  const rows = $derived(flowRows(presets, q));
  const groups = $derived(['Built in', 'Yours'].map((g) => ({ label: g, rows: rows.filter((r) => r.group === g) })).filter((g) => g.rows.length));
</script>

<div class="nf" data-testid="flow-start">
  <header>
    <div>
      <h2 id="{uid}-t">New flow</h2>
      <p>What should it start from? You get a copy to change: its steps, models, limits and checks. The original stays as it is.</p>
    </div>
    <button type="button" class="btn" onclick={oncancel}>Cancel</button>
  </header>
  <label class="input-group"><Icon name="search" size={13} /><input bind:this={box} type="search" placeholder="Filter flows" aria-label="Filter flows to start from" dir="auto" bind:value={q} /></label>
  {#each groups as g, i (i)}
    <section aria-label={g.label}>
      <h3>{g.label}</h3>
      <ul>
        {#each g.rows as r (r.id)}
          <li>
            <button type="button" data-testid="flow-from-{r.id}" onclick={() => onpick(r.value)}>
              <Icon name={presetIcon(r.value.icon)} size={16} />
              <span class="nf-text"><strong dir="auto">{r.value.name}</strong>{#if r.value.description}<span dir="auto">{r.value.description}</span>{/if}<small>{presetSummary(r.value.config)}</small></span>
            </button>
          </li>
        {/each}
      </ul>
    </section>
  {:else}
    <EmptyState variant="panel" icon="search" title="No flows match" actionLabel="Clear the filter" actionKind="secondary" onaction={() => (q = '')} />
  {/each}
</div>

<style>
  .nf {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    padding: var(--sp-7) var(--sp-8) var(--sp-9);
  }
  .nf > :global(*) {
    max-inline-size: 760px;
    margin-inline: auto;
  }
  header {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: var(--sp-6);
    margin-block-end: var(--sp-6);
  }
  h2 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  header p {
    margin: var(--sp-2) 0 0;
    font-size: var(--fs-m);
    line-height: 1.45;
    color: var(--text-dim);
  }
  h3 {
    margin: var(--sp-6) 0 var(--sp-3);
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
    overflow: hidden;
  }
  li + li {
    border-block-start: 1px solid var(--separator);
  }
  li button {
    inline-size: 100%;
    display: flex;
    align-items: flex-start;
    gap: var(--sp-4);
    padding: var(--sp-4) var(--sp-5);
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  li button:hover {
    background: var(--hover);
  }
  li button:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  li :global(svg) {
    flex: none;
    margin-block-start: var(--sp-1);
    color: var(--text-dim);
  }
  .nf-text {
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  strong {
    font-weight: 500;
  }
  .nf-text span,
  small {
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.4;
  }
  @media (max-width: 640px) {
    .nf {
      padding: var(--sp-6);
    }
  }
  @media (max-width: 1024px) {
    .nf input {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
