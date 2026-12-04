<script lang="ts">
  // Connection (edge) inspector: shows Source → Target, one-click branching
  // presets for condition/check steps, a custom condition expression input,
  // and Remove connection.
  import type { WorkflowEdge, WorkflowGraph } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { BRANCH_CONDITIONS, branchSide } from '../editor/canvasViewport';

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

  const fieldChips = $derived.by(() => {
    switch (source?.kind) {
      case 'condition':
        return [...BRANCH_CONDITIONS.condition];
      case 'check':
        return [...BRANCH_CONDITIONS.check, 'all_met == true'];
      case 'script':
        return ['exit_code == 0', 'exit_code != 0'];
      case 'review_run':
        return ['outcome == "approve"', 'outcome != "approve"', 'blocking.length == 0'];
      case 'human_approval':
        return ['approved == true', 'approved == false'];
      default:
        return ['output.ok == true', 'output.status == "done"', 'result == true'];
    }
  });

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
      <button type="button" class="btn small" class:active={isAlways} aria-pressed={isAlways} data-testid="wf-edge-preset-always" onclick={() => setCondition('')}>Always</button>
      {#if branch}
        <button type="button" class="btn small" class:active={side === 'yes'} aria-pressed={side === 'yes'} data-testid="wf-edge-preset-yes" onclick={() => setCondition(branch[0])}>Yes ({branch[0]})</button>
        <button type="button" class="btn small" class:active={side === 'no'} aria-pressed={side === 'no'} data-testid="wf-edge-preset-no" onclick={() => setCondition(branch[1])}>No ({branch[1]})</button>
      {/if}
    </div>
  </div>

  <div class="ei-sec">
    <label class="ei-label" for="{ids}-cond">Condition expression</label>
    <input
      dir="ltr"
      id="{ids}-cond"
      class="ei-input"
      type="text"
      placeholder="Leave blank to always run"
      value={edge.condition ?? ''}
      data-testid="wf-edge-condition"
      oninput={(e) => setCondition(e.currentTarget.value)}
    />
    <p class="ei-hint">Evaluated against the source step’s output (for example <code>result == true</code>).</p>
    <div class="ei-chips" role="group" aria-label="Quick output fields">
      {#each fieldChips as chip (chip)}
        <button type="button" class="ei-chip" class:on={normalized === chip} aria-pressed={normalized === chip} onclick={() => setCondition(chip)}>{chip}</button>
      {/each}
    </div>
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
  .ei-chip {
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .ei-chip:hover {
    color: var(--text);
    border-color: var(--border-strong);
  }
  .ei-chip.on {
    border-color: var(--accent-line);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .ei-foot {
    padding-block-start: var(--sp-3);
    border-block-start: 1px solid var(--border);
  }
</style>
