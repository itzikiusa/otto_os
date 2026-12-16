<script lang="ts">
  // The editor on a phone (ux.md §10): the steps as a read-only outline in
  // layout order (parallel steps indented); a tap opens the step in the
  // editor's inspector (a full-width sheet whose Done saves that step). The
  // graph itself — adding, deleting or connecting steps — is edited on a
  // larger screen.
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { WorkflowGraph, WorkflowTrigger } from '../../../lib/api/types';
  import { autoLayout } from './autoLayout';
  import { nodeIcon, nodeSummary } from './nodeSummary';

  interface Props {
    graph: WorkflowGraph;
    triggers?: readonly WorkflowTrigger[];
    defaultProvider: string;
    onopen: (id: string) => void;
  }
  let { graph, triggers = [], defaultProvider, onopen }: Props = $props();
  const layout = $derived(autoLayout(graph));
  const looseSet = $derived(new Set(layout.loose));
  const byId = $derived(new Map(graph.nodes.map((n) => [n.id, n])));
  const ctx = $derived({ nodes: graph.nodes, defaultProvider, triggerKinds: triggers.map((t) => t.kind) });
  const rows = $derived([
    ...layout.layers.flatMap((l) => l.map((id) => ({ id, nested: l.length > 1 }))),
    ...layout.loose.map((id) => ({ id, nested: false })),
  ]);
  let query = $state('');
  const visible = $derived(rows.filter(({ id }) => {
    const node = byId.get(id);
    return !query.trim() || [node?.name, node?.kind, id].join(' ').toLowerCase().includes(query.toLowerCase().trim());
  }));
</script>

<div class="po" data-testid="wf-phone-outline">
  <p class="po-note"><Icon name="layout" size={14} />The graph is edited on a larger screen. Tap a step to change its settings.</p>
  {#if rows.length > 8}
    <input class="input" dir="auto" type="search" aria-label="Find a step" placeholder="Find a step by name or type" bind:value={query} />
    {#if !visible.length}
      <span use:announceShown={'No matching steps'}>No matching steps</span>
      <button type="button" class="btn" onclick={() => query = ''}>Clear search</button>
    {/if}
  {/if}
  <ol class="po-list">
    {#each visible as r (r.id)}
      {@const n = byId.get(r.id)}
      {#if n}
        {@const isLoose = looseSet.has(r.id)}
        <li class:nested={r.nested} class:loose={isLoose}>
          <button type="button" class="po-row" data-node-id={n.id} onclick={() => onopen(n.id)}>
            <span class="po-tile"><Icon name={nodeIcon(n.kind)} size={16} /></span>
            <span class="po-text" dir="auto">
              <span class="po-name">{n.name || n.kind}</span>
              <span class="po-sum">{isLoose ? 'Not connected' : nodeSummary(n, ctx)}</span>
            </span>
            <Icon name="chevronRight" size={14} />
          </button>
        </li>
      {/if}
    {/each}
  </ol>
</div>

<style>
  .po {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding: var(--sp-3) var(--sp-4);
  }
  .po-note {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-2);
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .po-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
  }
  .po-list li.nested {
    padding-inline-start: var(--sp-5);
  }
  .po-row {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    inline-size: 100%;
    min-block-size: 56px;
    padding: var(--sp-2) 0;
    border: none;
    border-block-end: 1px solid var(--border);
    background: none;
    color: var(--text-dim);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .po-tile {
    display: grid;
    place-items: center;
    flex: none;
    inline-size: 32px;
    block-size: 32px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .po-text {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-inline-size: 0;
  }
  .po-name {
    color: var(--text);
    font-size: var(--fs-m);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .po-sum {
    font-size: var(--fs-s);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .loose .po-sum {
    color: var(--warning);
  }
  .po-row :global(svg:last-child) {
    flex: none;
  }
</style>
