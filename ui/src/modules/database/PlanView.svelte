<script lang="ts">
  // Normalized query-plan tree (from POST …/db/query-plan). Renders the engine's
  // EXPLAIN as a collapsible op·object·est-rows tree with red badges on costly
  // patterns (full scans, filesort, temp tables), plus a raw-JSON toggle.
  import PlanTask from './PlanTask.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { INT_FMT } from '../../lib/dateFmt';
  import { SvelteSet } from 'svelte/reactivity';
  import type { DbQueryPlan, DbPlanNode } from '../../lib/api/types';

  interface Props {
    plan: DbQueryPlan;
    onclose: () => void;
  }
  let { plan, onclose }: Props = $props();

  let sharing = $state(false);
  let rawMode = $state(false);
  // Node paths the user has collapsed (default: all expanded).
  const collapsed = new SvelteSet<string>();
  const expandedDetails = new SvelteSet<string>();
  function toggle(id: string): void {
    if (collapsed.has(id)) collapsed.delete(id);
    else collapsed.add(id);
  }
  function toggleDetail(id: string): void {
    if (expandedDetails.has(id)) expandedDetails.delete(id);
    else expandedDetails.add(id);
  }
  const treeMeta = $derived.by(() => {
    const branchIds: string[] = [];
    let maxRows = 0;
    const walk = (n: DbPlanNode, id: string): void => {
      if (n.est_rows != null && n.est_rows > maxRows) maxRows = n.est_rows;
      const kids = n.children ?? [];
      if (kids.length > 0) {
        branchIds.push(id);
        kids.forEach((child, i) => walk(child, `${id}.${i}`));
      }
    };
    walk(plan.root, '0');
    return { branchIds, maxRows };
  });
  function expandAll(): void {
    collapsed.clear();
  }
  function collapseAll(): void {
    collapsed.clear();
    for (const id of treeMeta.branchIds) collapsed.add(id);
  }
  function copyPlanJson(): void {
    void copyWithToast(JSON.stringify(plan.raw, null, 2), 'Plan JSON');
  }
</script>

{#if sharing}
  {#key plan}<PlanTask {plan} onclose={() => (sharing = false)} />{/key}
{/if}
<div class="plan-panel">
  <div class="plan-head">
    <Icon name="zap" size={13} />
    <span class="plan-title">Query plan</span>
    <span class="plan-engine mono">{plan.engine}</span>
    <span class="plan-grow"></span>
    {#if !rawMode && treeMeta.branchIds.length > 0}
      <button class="plan-btn" onclick={expandAll} disabled={collapsed.size === 0} title="Expand all plan nodes">
        <Icon name="unfold" size={12} />Expand all
      </button>
      <button class="plan-btn" onclick={collapseAll} disabled={collapsed.size >= treeMeta.branchIds.length} title="Collapse all plan nodes">
        <Icon name="fold" size={12} />Collapse all
      </button>
    {/if}
    <button class="plan-btn" onclick={() => (sharing = true)} title="Preview a sanitized plan before sharing it as a task comment">Share with task…</button>
    <button class="plan-btn" onclick={copyPlanJson} title="Copy raw EXPLAIN JSON">
      <Icon name="copy" size={12} />Copy JSON
    </button>
    <button
      class="plan-btn"
      class:on={rawMode}
      onclick={() => (rawMode = !rawMode)}
      title="Toggle the engine’s raw EXPLAIN JSON"
    >
      <!-- An ACTION button: its name says which view a press shows ("Tree" /
           "Raw JSON"), so it carries no aria-pressed (that would read as
           "Tree, pressed" while the raw view is open). -->
      <Icon name="grid" size={12} />{rawMode ? 'Tree' : 'Raw JSON'}
    </button>
    <button class="plan-close" onclick={onclose} aria-label="Close plan" title="Close plan"><Icon name="x" size={13} /></button>
  </div>
  {#if rawMode}
    <pre class="plan-raw mono">{JSON.stringify(plan.raw, null, 2)}</pre>
  {:else}
    <div class="plan-tree">
      {@render node(plan.root, '0', 0)}
    </div>
  {/if}
</div>

{#snippet node(n: DbPlanNode, id: string, depth: number)}
  {@const kids = n.children ?? []}
  {@const open = !collapsed.has(id)}
  {@const pct = n.est_rows != null && treeMeta.maxRows > 0 ? Math.max(4, Math.round((n.est_rows / treeMeta.maxRows) * 100)) : 0}
  {@const detailOpen = expandedDetails.has(id)}
  <div class="plan-row" style="padding-inline-start: {depth * 16 + 6}px">
    {#if kids.length > 0}
      <button class="plan-caret" onclick={() => toggle(id)} aria-label={open ? 'Collapse node' : 'Expand node'} title={open ? 'Collapse node' : 'Expand node'}>
        <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
      </button>
    {:else}
      <span class="plan-caret-spacer"></span>
    {/if}
    <span class="plan-op">{n.op}</span>
    {#if n.object}<span class="plan-object mono">{n.object}</span>{/if}
    {#if n.est_rows != null}
      <span class="plan-cost" title={`~${INT_FMT.format(Math.round(n.est_rows))} estimated rows (${pct}% of max)`}>
        <span class="plan-bar-track" aria-hidden="true">
          <span class="plan-bar-fill" class:high={pct >= 75} class:warn={pct >= 40 && pct < 75} style="width:{pct}%"></span>
        </span>
        <span class="plan-rows">~{INT_FMT.format(Math.round(n.est_rows))} rows</span>
      </span>
    {/if}
    {#if n.detail}
      <button
        type="button"
        class="plan-detail"
        class:expanded={detailOpen}
        aria-expanded={detailOpen}
        onclick={() => toggleDetail(id)}
        title={detailOpen ? 'Click to collapse detail' : `${n.detail} — click to expand`}
      >{n.detail}</button>
    {/if}
    {#each n.warnings ?? [] as w, wi (wi)}
      <span class="plan-warn" title={w}><Icon name="zap" size={12} />{w}</span>
    {/each}
  </div>
  {#if open}
    {#each kids as child, i (i)}
      {@render node(child, `${id}.${i}`, depth + 1)}
    {/each}
  {/if}
{/snippet}

<style>
  .plan-panel {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    min-height: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    overflow: hidden;
  }
  .plan-head {
    flex-wrap: wrap; max-height: 40%; overflow-y: auto;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
    background: var(--surface-2);
    flex-shrink: 0;
  }
  .plan-title {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .plan-engine {
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    background: var(--surface);
    border: 1px solid var(--border);
    padding: 1px 6px;
    border-radius: 999px;
  }
  .plan-grow {
    flex: 1;
  }
  .plan-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text-dim);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    padding: 2px 8px;
    cursor: pointer;
  }
  .plan-btn:hover,
  .plan-btn.on {
    color: var(--accent-text);
    border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
  }
  .plan-close {
    display: inline-flex;
    place-items: center;
    border: none;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    padding: 2px;
    border-radius: var(--radius-s);
  }
  .plan-close:hover {
    color: var(--text);
    background: var(--hover);
  }
  .plan-tree,
  .plan-raw {
    overflow: auto;
    min-height: 0;
    margin: 0;
  }
  .plan-tree {
    padding: 6px 8px;
  }
  .plan-raw {
    padding: 10px;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text);
    white-space: pre;
  }
  .plan-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: 24px;
    font-size: var(--fs-s);
    color: var(--text);
    flex-wrap: wrap;
  }
  .plan-caret {
    display: grid;
    place-items: center;
    width: 16px;
    height: 16px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    border-radius: var(--radius-s);
    cursor: pointer;
    flex-shrink: 0;
  }
  .plan-caret:hover {
    color: var(--text);
  }
  .plan-caret-spacer {
    width: 16px;
    flex-shrink: 0;
  }
  .plan-op {
    font-weight: 600;
  }
  .plan-object {
    font-size: var(--fs-s);
    color: var(--accent-text);
  }
  .plan-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .plan-cost {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
  }
  .plan-bar-track {
    inline-size: 48px;
    block-size: 5px;
    border-radius: 999px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .plan-bar-fill {
    display: block;
    block-size: 100%;
    border-radius: 999px;
    background: var(--accent);
  }
  .plan-bar-fill.warn {
    background: var(--status-warn);
  }
  .plan-bar-fill.high {
    background: var(--status-exited);
  }
  .plan-rows {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .plan-detail {
    border: 0;
    padding: 0;
    background: transparent;
    font: inherit;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 340px;
    text-align: start;
    cursor: pointer;
  }
  .plan-detail:hover {
    color: var(--text);
  }
  .plan-detail.expanded {
    max-width: none;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    color: var(--text);
  }
  .plan-warn {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-size: var(--fs-xs);
    color: var(--danger);
    background: color-mix(in srgb, var(--status-exited) 14%, transparent);
    border: 1px solid color-mix(in srgb, var(--status-exited) 35%, transparent);
    border-radius: 999px;
    padding: 0 6px;
  }
</style>
