<script lang="ts">
  // Connection (edge) inspector: shows Source → Target, one-click branching
  // presets for condition/check steps, a custom condition expression input,
  // and Remove connection.
  import type { WorkflowEdge, WorkflowGraph } from '../../../lib/api/types';
  import { paramBool } from './util';
  import Icon from '../../../lib/components/Icon.svelte';
  import { BRANCH_CONDITIONS, branchSide, edgeSuggestions, needsEdgeReview } from '../editor/canvasViewport';

  interface Props {
    edge: WorkflowEdge;
    graph: WorkflowGraph;
    onedit: (mutate: (e: WorkflowEdge) => void) => void;
    ondelete: (id: string) => void;
  }
  let { edge, graph, onedit, ondelete }: Props = $props();
  const ids = $props.id();

  const source = $derived(graph.nodes.find((n) => n.id === edge.source) ?? null);
  const target = $derived(graph.nodes.find((n) => n.id === edge.target) ?? null);
  const sourceLabel = $derived(source ? (source.name || source.kind) : edge.source);
  const targetLabel = $derived(target ? (target.name || target.kind) : edge.target);
  const branch = $derived(source ? BRANCH_CONDITIONS[source.kind] : undefined);

  const normalized = $derived((edge.condition ?? '').replace(/\s+/g, ' ').trim());
  const isAlways = $derived(!normalized);
  const side = $derived(branchSide(source?.kind, normalized));

  const routeRejection = $derived(source?.kind === 'human_approval' && paramBool(source, 'route_rejection'));
  const fieldChips = $derived(edgeSuggestions(source?.kind, routeRejection));

  function setCondition(value: string): void {
    const trimmed = value.trim();
    onedit((e) => {
      if (trimmed) e.condition = value;
      else delete e.condition;
    });
  }
</script>

<div class="ei" data-testid="wf-edge-inspector" data-edge-id={edge.id}>
  <p class="ei-kind"><Icon name="link" size={12} />Connection</p>
  <div class="ei-route" data-testid="wf-edge-route">
    <span class="ei-node ellipsis" dir="auto" title={sourceLabel}>{sourceLabel}</span>
    <Icon name="chevronRight" size={12} />
    <span class="ei-node ellipsis" dir="auto" title={targetLabel}>{targetLabel}</span>
  </div>

  <div class="ei-sec">
    <span class="ei-label">When to follow</span>
    <div class="ei-presets" role="group" aria-label="Branch condition presets">
      <button type="button" class="btn small" class:active={isAlways} aria-pressed={isAlways} data-testid="wf-edge-preset-always" onclick={() => setCondition('')}>{routeRejection ? 'On approval' : 'Always'}</button>
      {#if branch}
        <button type="button" class="btn small" class:active={side === 'yes'} aria-pressed={side === 'yes'} data-testid="wf-edge-preset-yes" onclick={() => setCondition(branch[0])} title={branch[0]}>Yes</button>
        <button type="button" class="btn small" class:active={side === 'no'} aria-pressed={side === 'no'} data-testid="wf-edge-preset-no" onclick={() => setCondition(branch[1])} title={branch[1]}>No</button>
      {/if}
    </div>
    {#if source?.kind === 'check'}
      <p class="ei-hint">Yes follows an achieved verdict. No follows continue or blocked. A missing verdict follows neither.</p>
    {:else if routeRejection}
      <p class="ei-hint">Only <code>output.approved == false</code> runs after rejection.</p>
    {/if}
  </div>

  <div class="ei-sec">
    <label class="ei-label" for="{ids}-cond">Condition expression</label>
    <textarea
      dir="ltr"
      id="{ids}-cond"
      class="ei-input"
      rows="2"
      spellcheck="false"
      placeholder={routeRejection ? 'Leave blank to run on approval' : 'Leave blank to always run'}
      value={edge.condition ?? ''}
      data-testid="wf-edge-condition"
      oninput={(e) => setCondition(e.currentTarget.value)}
    ></textarea>
    {#if needsEdgeReview(normalized)}
      <p class="ei-hint review" data-testid="wf-edge-review">
        {#if normalized.startsWith('output.verdict')}
          Review this condition. A missing verdict also matches. Choose No to require a known negative verdict.
        {:else}
          Review this condition. Bare fields resolve to null. Select a preset or specify the intended scope.
        {/if}
      </p>
    {/if}
    <p class="ei-hint">Use <code>output</code> for the source step’s result, <code>input</code> for its input, <code>node</code> for step details or <code>run</code> for run data.</p>
    {#if fieldChips.length}
      <div class="ei-chips" role="group" aria-label="Quick output fields">
        {#each fieldChips as chip (chip)}
          <button type="button" class="btn small ghost" aria-pressed={normalized === chip} onclick={() => setCondition(chip)}><span class="mono" dir="ltr">{chip}</span></button>
        {/each}
      </div>
    {/if}
  </div>

  <div class="ei-foot">
    <button type="button" class="btn small danger" data-testid="wf-edge-remove" onclick={() => ondelete(edge.id)}>
      <Icon name="trash" size={12} /> Remove connection
    </button>
  </div>
</div>

<style>
  .ei {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    min-inline-size: 0;
  }
  .ei-kind {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ei-route {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text);
    min-inline-size: 0;
  }
  .ei-route :global(svg) {
    flex: none;
    color: var(--text-dim);
  }
  .ei-node {
    min-inline-size: 0;
    flex: 0 1 auto;
  }
  .ei-sec {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .ei-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .ei-presets {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .ei-presets :global(.btn.active) {
    border-color: var(--accent-line);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .ei-input {
    resize: vertical;
    line-height: 1.5;
    min-block-size: 4em;
    inline-size: 100%;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    padding: var(--sp-2) var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .ei-input:focus {
    outline: none;
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .ei-hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ei-chips {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-1);
  }
  .review {
    padding: var(--sp-3);
    background: var(--warning-soft);
    color: var(--warning);
    border-radius: var(--radius-s);
  }
  .ei-chips button {
    max-inline-size: 100%;
    block-size: auto;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .ei-foot {
    padding-block-start: var(--sp-3);
    border-block-start: 1px solid var(--border);
  }
</style>
