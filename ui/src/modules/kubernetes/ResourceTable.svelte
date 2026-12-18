<script lang="ts" module>
  import { getCollator } from '../../lib/intlCache';
  const K8S_SORT_COLLATOR = getCollator(undefined, { numeric: true, sensitivity: 'base' });
</script>

<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  // k9s-style resource table: sticky header row + `VirtualList` body sharing
  // one CSS grid template, health-colored status pill, keyboard-navigable rows
  // (listbox/option semantics — the whole table is one selection widget).
  import { tick, untrack } from 'svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import type { K8sResourceKind, K8sRow } from '../../lib/api/types';
  import { columnsFor, gridTemplate, minimumGridWidth, type Column } from './columns';
  import { healthTone, kindDef, kubectlErrorSummary, rowAge } from './k8s-util';

  interface Props {
    kind: K8sResourceKind;
    rows: K8sRow[];
    /** Rows before the text filter (for the "n of m" footer). */
    total: number;
    hasMetrics: boolean;
    allNamespaces: boolean;
    loading: boolean;
    error: string;
    selected: { ns: string; name: string } | null;
    onselect: (row: K8sRow) => void;
    onopen: (row: K8sRow) => void;
    onmenu: (e: MouseEvent | KeyboardEvent, row: K8sRow) => void;
    onretry: () => void;
    /** The text filter hiding rows, named in the filtered-empty state. */
    filter?: string;
    /** Filtered-empty "Clear filter" action (UX-5-16). */
    onclearfilter?: () => void;
    /** K-1: the view these rows belong to — the remembered scroll offset is
     *  restored once per key when its rows first render. */
    scrollKey?: string;
    initialScroll?: (key: string) => number;
    onscrolled?: (key: string, top: number) => void;
  }
  let { kind, rows, total, hasMetrics, allNamespaces, loading, error, selected, onselect, onopen, onmenu, onretry, filter = '', onclearfilter, scrollKey = '', initialScroll, onscrolled }: Props = $props();

  let bodyEl = $state<HTMLDivElement | null>(null);
  let tableEl = $state<HTMLDivElement | null>(null);
  let restoredFor: string | null = null;
  $effect(() => {
    const key = scrollKey;
    const el = bodyEl;
    const n = rows.length;
    if (!el || !n || restoredFor === key) return;
    restoredFor = key;
    const top = untrack(() => initialScroll?.(key) ?? 0);
    const list = el.querySelector<HTMLElement>('.vlist');
    if (list && top > 0) list.scrollTop = top;
  });
  let scrollTimer: ReturnType<typeof setTimeout> | null = null;
  function onBodyScroll(e: Event): void {
    const t = e.target as HTMLElement | null;
    if (!t?.classList.contains('vlist') || !onscrolled) return;
    const key = scrollKey;
    const top = t.scrollTop;
    if (scrollTimer) clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => {
      scrollTimer = null;
      onscrolled(key, top);
    }, 200);
  }
  $effect(() => () => {
    if (scrollTimer) {
      clearTimeout(scrollTimer);
      scrollTimer = null;
    }
  });
  const errSummary = $derived(kubectlErrorSummary(error));

  const ROW_H = 30;
  const cols = $derived(columnsFor(kind, rows, hasMetrics, allNamespaces));
  const template = $derived(gridTemplate(cols));
  const minimumWidth = $derived(minimumGridWidth(cols, 10, 12));
  const isSel = (r: K8sRow): boolean => !!selected && selected.name === r.name && selected.ns === r.namespace;

  // Per-kind client-side column sort (default: API order; click toggles asc/desc/clear).
  let sortKey = $state<string | null>(null);
  let sortDir = $state<'asc' | 'desc'>('asc');
  $effect(() => {
    void kind;
    untrack(() => {
      sortKey = null;
      sortDir = 'asc';
      if (tableEl) tableEl.scrollLeft = 0;
    });
  });
  function toggleSort(c: Column): void {
    if (sortKey === c.key) {
      if (sortDir === 'asc') sortDir = 'desc';
      else sortKey = null;
    } else {
      sortKey = c.key;
      sortDir = c.num ? 'desc' : 'asc';
    }
  }
  function sortMetric(r: K8sRow, c: Column): number | string {
    switch (c.key) {
      case 'restarts': return r.restarts ?? -1;
      case 'cpu': return r.cpu ?? -1;
      case 'mem': return r.mem ?? -1;
      case 'age': return rowAge(r);
      default: {
        const v = c.value(r);
        if (c.num) {
          const n = Number.parseFloat(v);
          return Number.isFinite(n) ? n : -1;
        }
        return v;
      }
    }
  }
  const sortedRows = $derived.by(() => {
    if (!sortKey) return rows;
    const col = cols.find((c) => c.key === sortKey);
    if (!col) return rows;
    const dir = sortDir === 'asc' ? 1 : -1;
    const keyed = new Array<{ r: K8sRow; v: number | string }>(rows.length);
    for (let i = 0; i < rows.length; i++) keyed[i] = { r: rows[i], v: sortMetric(rows[i], col) };
    keyed.sort((a, b) => {
      if (typeof a.v === 'number' && typeof b.v === 'number') return (a.v - b.v) * dir;
      return K8S_SORT_COLLATOR.compare(String(a.v), String(b.v)) * dir;
    });
    return keyed.map((k) => k.r);
  });

  /** Workspace shortcuts use the same order as the arrow keys. */
  export function orderedRows(): readonly K8sRow[] {
    return sortedRows;
  }

  // Roving tabindex: one tab stop for the whole listbox. VirtualList pins
  // `activeIdx` so scrolling never removes the sole keyboard tab stop.
  const activeIdx = $derived.by(() => {
    if (!sortedRows.length) return -1;
    if (selected) {
      const idx = sortedRows.findIndex((r) => isSel(r));
      if (idx >= 0) return idx;
    }
    return 0;
  });

  let scrollIndex = $state(-1);
  let scrollVersion = $state(0);
  async function scrollRowIntoView(j: number): Promise<void> {
    scrollIndex = j;
    scrollVersion += 1;
    await tick();
    scrollIndex = -1;
  }

  function rowKey(e: KeyboardEvent, r: K8sRow, i: number): void {
    if (e.key === 'Enter') {
      e.preventDefault();
      onopen(r);
    } else if (e.key === ' ') {
      e.preventDefault();
      onselect(r);
    } else if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
      onmenu(e, r);
    } else if (
      e.key === 'ArrowDown' ||
      e.key === 'ArrowUp' ||
      e.key === 'Home' ||
      e.key === 'End' ||
      e.key === 'PageDown' ||
      e.key === 'PageUp'
    ) {
      e.preventDefault();
      const page = Math.max(1, Math.floor((bodyEl?.clientHeight ?? 300) / ROW_H) - 1);
      const raw =
        e.key === 'Home'
          ? 0
          : e.key === 'End'
            ? sortedRows.length - 1
            : e.key === 'PageDown'
              ? i + page
              : e.key === 'PageUp'
                ? i - page
                : e.key === 'ArrowDown'
                  ? i + 1
                  : i - 1;
      const j = Math.max(0, Math.min(sortedRows.length - 1, raw));
      const next = sortedRows[j];
      if (!next) return;
      onselect(next);
      // Scroll destination into the virtual window first, then focus after render.
      void scrollRowIntoView(j).then(() => {
        bodyEl?.querySelector<HTMLElement>(`[data-i="${j}"]`)?.focus();
      });
    }
  }
  let staleDismissed = $state(false);
  $effect(() => {
    void error;
    untrack(() => {
      staleDismissed = false;
    });
  });
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  // Only the stale-banner case (rows still shown); the empty-table error is LoadState's.
  const staleError = $derived(rows.length && error ? error : '');
  $effect(() => { if (staleError) announce(`Couldn’t refresh — showing the last good load. ${staleError}`, { assertive: true }); });
</script>

<div class="rt" bind:this={tableEl} style:--grid-min={minimumWidth} data-testid="k8s-resource-table">
  <div class="rt-head" style="grid-template-columns:{template}">
    {#each cols as c (c.key)}
      <button
        type="button"
        class="rt-hcell rt-sort"
        class:num={c.num}
        class:sorted={sortKey === c.key}
        aria-label="Sort by {c.label}"
        aria-pressed={sortKey === c.key}
        onclick={() => toggleSort(c)}
      >
        <span class="rt-hlabel">{c.label}</span>
        {#if sortKey === c.key}<span class="rt-arrow" aria-hidden="true">{sortDir === 'asc' ? '↑' : '↓'}</span>{/if}
      </button>
    {/each}
  </div>

  {#if error && !rows.length}
    <div class="rt-state" data-testid="k8s-table-error">
      <LoadState what={kindDef(kind).label.toLowerCase()} error={errSummary} empty {onretry} />
      {#if errSummary !== error.trim()}
        <details class="rt-raw">
          <summary>Show kubectl output</summary>
          <pre>{error}</pre>
        </details>
      {/if}
    </div>
  {:else if loading && !rows.length}
    <div class="rt-state"><Skeleton rows={8} height={26} /></div>
  {:else if !rows.length}
    <div class="rt-state">
      <EmptyState icon="box" title={total ? (filter ? `No ${kindDef(kind).label.toLowerCase()} match “${filter}”` : 'No rows match the filter') : `No ${kindDef(kind).label.toLowerCase()} here`} body={total ? `${total} hidden by the filter.` : 'Try another namespace, or "All namespaces".'} actionLabel={total && onclearfilter ? 'Clear filter' : undefined} actionKind="secondary" onaction={total ? onclearfilter : undefined} />
    </div>
  {:else}
    <div class="rt-body" bind:this={bodyEl} onscrollcapture={onBodyScroll} role="listbox" aria-label="{kindDef(kind).label} rows" aria-multiselectable="false">
      <VirtualList
        items={sortedRows}
        estimateHeight={ROW_H}
        class="rt-vlist"
        key={(r) => `${r.namespace}/${r.name}`}
        pinnedIndex={activeIdx}
        {scrollIndex}
        {scrollVersion}
      >
        {#snippet row(r, i)}
          <div use:rowMenu
            class="rt-row"
            class:selected={isSel(r)}
            role="option"
            aria-selected={isSel(r)}
            tabindex={i === activeIdx ? 0 : -1}
            data-i={i}
            data-testid="k8s-row"
            style="grid-template-columns:{template};height:{ROW_H}px"
            onclick={() => onselect(r)}
            ondblclick={() => onopen(r)}
            onkeydown={(e) => rowKey(e, r, i)}
            oncontextmenu={(e) => onmenu(e, r)}
          >
            {#each cols as c (c.key)}
              {@const v = c.value(r)}
              <div class="rt-cell" class:resource-name={c.key === 'name'} class:num={c.num} class:mono={c.mono} title={v}>
                {#if c.status}
                  {@const tone = healthTone(r.health, r.status)}
                  <Badge {tone} dot live={tone === 'info'}><span class="st-txt">{v}</span></Badge>
                {:else if c.key === 'name' && v.length > 6}
                  <!-- Preserve the generated pod suffix without changing the virtual row height. -->
                  <span class="name-start">{v.slice(0, -6)}</span><span class="name-suffix">{v.slice(-6)}</span>
                {:else}
                  {v}
                {/if}
              </div>
            {/each}
          </div>
        {/snippet}
      </VirtualList>
    </div>
    {#if error && !staleDismissed}
      <div class="rt-stale">
        <div class="rt-stale-msg">
          <LoadState variant="compact" what="list refresh" error={`Couldn’t refresh — showing the last good load. ${errSummary}`} {onretry} empty={false} />
        </div>
        <button type="button" class="icon-btn" onclick={() => (staleDismissed = true)} aria-label="Dismiss error" title="Dismiss error"><Icon name="x" size={12} /></button>
      </div>
    {/if}
  {/if}
</div>

<style>
  .rt {
    display: flex;
    flex-direction: column;
    min-height: 0;
    height: 100%;
    overflow-x: auto;
    overflow-y: hidden;
    font-size: var(--fs-m);
  }
  .rt-head,
  .rt-row {
    display: grid;
    align-items: center;
    column-gap: 10px;
    padding: 0 12px;
    /* Header + every row are SEPARATE grids sharing one template. They must
       resolve against the SAME width or the `fr` tracks drift per row (a row
       with a long node name used to grow wider than its neighbours and its
       cells slid out from under the header). Fixed width = identical tracks;
       the minmax() floors still force horizontal overflow on narrow panes. */
    width: 100%;
    box-sizing: border-box;
  }
  .rt-head {
    position: sticky;
    top: 0;
    z-index: 1;
    height: 28px;
    background: var(--surface);
    border-block-end: 1px solid var(--separator);
    min-inline-size: var(--grid-min);
    flex-shrink: 0;
    font-weight: 600;
    letter-spacing: .06em;
    text-transform: uppercase;
    color: var(--text-dim);
    overflow: hidden;
    scrollbar-gutter: stable;
  }
  .rt-body {
    flex: 1;
    min-height: 0;
    min-inline-size: var(--grid-min);
    overflow: hidden;
    display: flex;
    flex-direction: column;
  }
  .rt-body :global(.rt-vlist) {
    flex: 1;
    min-height: 0;
    height: 100%;
    scrollbar-gutter: stable;
  }
  .rt-row {
    font-size: var(--fs-m);
    border-block-end: 1px solid var(--separator);
    cursor: default;
    outline: none;
    width: 100%;
    box-sizing: border-box;
  }
  .rt-row:hover {
    background: var(--hover);
  }
  .rt-row.selected {
    background: var(--accent-soft);
  }
  .rt-row:focus-visible {
    box-shadow: inset 0 0 0 2px var(--accent-line-strong);
  }
  .rt-cell,
  .rt-hcell {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .resource-name { display: flex; direction: ltr; color: var(--text); font-weight: 600; }
  .name-start { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; }
  .name-suffix { flex: none; }
  .selected .resource-name { color: var(--accent-text); }
  .rt-sort {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: none;
    background: transparent;
    padding: 0;
    margin: 0;
    font: inherit;
    font-size: var(--fs-xs);
    color: inherit;
    letter-spacing: inherit;
    text-transform: inherit;
    cursor: pointer;
    text-align: start;
  }
  .rt-sort.num {
    justify-content: flex-end;
  }
  .rt-sort:hover,
  .rt-sort.sorted {
    color: var(--text);
  }
  .rt-hlabel {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rt-arrow {
    flex-shrink: 0;
    color: var(--accent-text);
  }
  .num {
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  /* The status Badge may shrink to the column so a long status ellipsizes
     (the cell's title carries the full text). */
  .rt-cell :global(.badge) {
    max-width: 100%;
    border-color: transparent;
    font-weight: 600;
  }
  /* Ellipsis only applies to a block-level text box, not to a bare text node
     inside an inline-flex pill (long statuses were cut mid-character). */
  .st-txt {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rt-state {
    position: sticky;
    inset-inline-start: 0;
    padding: 12px;
    overflow: auto;
  }
  .rt-raw {
    max-width: 640px;
    margin: 4px auto 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .rt-raw summary {
    cursor: pointer;
    text-align: center;
  }
  .rt-raw pre {
    margin: 8px 0 0;
    padding: 8px 10px;
    max-height: 220px;
    overflow: auto;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    direction: ltr;
  }
  .rt-stale {
    display: flex;
    gap: 6px;
    align-items: center;
    padding: 4px 12px;
    font-size: var(--fs-xs);
    color: var(--danger);
    border-top: 1px solid var(--border);
    background: color-mix(in srgb, var(--status-exited) 8%, var(--surface));
  }
  .rt-stale-msg {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
