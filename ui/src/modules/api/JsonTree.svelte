<script lang="ts">
  import { rowMenu } from '../../lib/rowMenu';
  // Collapsible JSON tree for the response viewer. Objects/arrays fold; the
  // root and, within a row budget, its child containers start open
  // (`autoOpenPaths` — a wide root array no longer mounts every row). A search query highlights matching keys and
  // values and opens their ancestors. Right-click (or the row's menu key) a
  // node to copy its JSONPath or value. Large containers render in pages.
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { copyApiText } from './copyApiText';
  import { autoOpenPaths, childPath, preview, searchTree } from '../../lib/api/jsonTree';
  import { flattenJsonTree, JSON_TREE_BRANCH_PAGE, JSON_TREE_ROW_BUDGET } from './jsonTreeRows';

  interface Props {
    value: unknown;
    query?: string;
    selected?: ReadonlySet<string>;
    onselectpath?: (path: string) => void;
  }
  let { value, query = '', selected, onselectpath }: Props = $props();

  const PAGE = JSON_TREE_BRANCH_PAGE;
  const BUDGET_STEP = JSON_TREE_ROW_BUDGET;
  const found = $derived(searchTree(value, query));
  const autoOpen = $derived(autoOpenPaths(value, PAGE));
  let toggled = $state<Record<string, boolean>>({});
  let shown = $state<Record<string, number>>({});
  let rowBudget = $state(BUDGET_STEP);

  // Reset the shared row budget when the payload or search query changes so
  // a previous expanded view doesn't carry an unbounded budget forward.
  $effect(() => {
    void value;
    void query;
    rowBudget = BUDGET_STEP;
  });

  function isOpen(path: string, depth: number): boolean {
    if (path in toggled) return toggled[path];
    if (query.trim()) return found.open.has(path);
    return depth < 2 && autoOpen.has(path);
  }
  function toggle(path: string, depth: number): void {
    toggled[path] = !isOpen(path, depth);
  }
  const flattened = $derived(
    flattenJsonTree({
      value,
      isOpen,
      hits: found.hits,
      shown,
      childPath,
      preview,
      rowBudget,
      branchPage: PAGE,
    }),
  );
  function menu(e: MouseEvent | KeyboardEvent, path: string, v: unknown): void {
    ctxMenu.show(e, [
      { label: 'Copy JSONPath', icon: 'link', action: () => void copyApiText(path, 'JSONPath') },
      { label: 'Copy value', icon: 'copy', action: () => void copyApiText(typeof v === 'string' ? v : JSON.stringify(v, null, 2), 'value') },
    ]);
  }
</script>

{#snippet selector(path: string)}
  {#if onselectpath && selected}
    <input type="checkbox" aria-label={`Select ${path}`} checked={selected.has(path)} onchange={() => onselectpath?.(path)} />
  {/if}
{/snippet}

<div class="jtree mono" dir="ltr">
  {#each flattened.rows as r (r.id)}
    {#if r.kind === 'container'}
      <div class="jt-row" class:hit={r.hit} style:padding-inline-start="{r.depth * 16}px">
        {@render selector(r.path)}
        <button use:rowMenu class="tog" onclick={() => toggle(r.path, r.depth)} oncontextmenu={(e) => menu(e, r.path, r.value)} aria-expanded={r.open} title={r.path}>
          <Icon name={r.open ? 'chevronDown' : 'chevronRight'} size={12} />
          {#if r.key !== null}<span class="k">{typeof r.key === 'number' ? r.key : JSON.stringify(r.key)}</span><span class="p">:</span>{/if}
          <span class="p">{r.isArray ? '[' : '{'}</span>
          {#if !r.open}<span class="pv">{r.previewText}</span><span class="p">{r.isArray ? ']' : '}'}</span>{/if}
        </button>
      </div>
    {:else if r.kind === 'leaf'}
      <div class="jt-row" class:hit={r.hit} style:padding-inline-start="{r.depth * 16}px">
        {@render selector(r.path)}
        <button use:rowMenu class="leaf" oncontextmenu={(e) => menu(e, r.path, r.value)} onkeydown={(e) => { if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) menu(e, r.path, r.value); }} title={r.path}>
          {#if r.key !== null}<span class="k">{typeof r.key === 'number' ? r.key : JSON.stringify(r.key)}</span><span class="p">:</span>{/if}
          <span class="v {r.valueKind}">{r.displayValue}</span>
        </button>
      </div>
    {:else if r.kind === 'more-branch'}
      <div class="jt-row" style:padding-inline-start="{r.depth * 16}px">
        <button class="more" onclick={() => (shown[r.path] = (shown[r.path] ?? PAGE) + PAGE)}>Show {r.nextBatch} more of {r.remaining}</button>
      </div>
    {:else}
      <div class="jt-row close" style:padding-inline-start="{r.depth * 16 + 14}px"><span class="p">{r.isArray ? ']' : '}'}</span></div>
    {/if}
  {/each}
  {#if flattened.budgetCapped}
    <div class="jt-row">
      <button class="more" onclick={() => (rowBudget += BUDGET_STEP)}>
        Showing first {flattened.rows.length} tree rows — show {BUDGET_STEP} more
      </button>
    </div>
  {/if}
</div>

<style>
  .jtree {
    font-size: var(--fs-s);
    line-height: 1.6;
    padding: 6px 8px;
    user-select: text;
  }
  .jt-row {
    display: flex;
    align-items: center;
    min-height: 20px;
    border-radius: var(--radius-s);
  }
  @media (max-width: 640px), (pointer: coarse) {
    .jt-row input { inline-size: 20px; block-size: 20px; margin: 8px; flex-shrink: 0; }
  }
  .jt-row.hit {
    background: var(--warning-soft);
  }
  .tog,
  .leaf {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    max-width: 100%;
    padding: 0 4px;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    cursor: pointer;
    text-align: start;
    border-radius: var(--radius-s);
  }
  .leaf {
    cursor: text;
    padding-inline-start: 20px;
  }
  .tog:hover,
  .leaf:hover {
    background: var(--hover);
  }
  .k {
    color: var(--accent-text);
    flex-shrink: 0;
  }
  .p,
  .pv {
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .v {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .v.string { color: var(--success); }
  .v.number { color: var(--info); }
  .v.boolean { color: var(--warning); }
  .v.null { color: var(--text-dim); font-style: italic; }
  .more {
    border: none;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    padding-block: 0; padding-inline: 20px 4px;
  }
</style>
