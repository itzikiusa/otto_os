<script module lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  import { getCollator } from '../../../lib/intlCache';
  const OUTLINE_COLLATOR = getCollator();
</script>

<script lang="ts">
  // Secondary Project Explorer tabs (`Structure` symbol outline and the one
  // `Breakpoints` list, `debug/IdeBreakpointsList.svelte`) extracted from
  // `IdeProjectTree.svelte` to keep every file < 460 LOC.
  import { tick } from 'svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { scrollBehavior } from '../../../lib/motion';
  import { rowMenu } from '../../../lib/rowMenu';
  import type { BadgeTone } from '../../../lib/status';
  import {
    ide,
    type IdeSymbolNode,
  } from '../ideStore.svelte';
  import { ideAgent } from '../store/ideAgentController.svelte';
  import IdeBreakpointsList from '../debug/IdeBreakpointsList.svelte';
  import { ideLayout } from '../shell/ideLayout.svelte';

  export interface FlatSymbolNode {
    sym: IdeSymbolNode;
    depth: number;
  }

  interface Props {
    tab: 'structure' | 'breakpoints';
    flatSymbols: FlatSymbolNode[];
  }

  let { tab, flatSymbols }: Props = $props();

  type OutlineSort = 'order' | 'alpha' | 'kind';
  let outlineFilter = $state('');
  let outlineSort = $state<OutlineSort>('order');
  let activeFocusIdx = $state(0);
  let scrollEl = $state<HTMLDivElement | null>(null);

  const displayedSymbols = $derived.by((): FlatSymbolNode[] => {
    const q = outlineFilter.trim().toLowerCase();
    let list = q
      ? flatSymbols.filter(
          (item) =>
            item.sym.name.toLowerCase().includes(q) ||
            item.sym.kind.toLowerCase().includes(q),
        )
      : flatSymbols;
    if (outlineSort === 'alpha') {
      list = [...list].sort((a, b) => OUTLINE_COLLATOR.compare(a.sym.name, b.sym.name));
    } else if (outlineSort === 'kind') {
      list = [...list].sort((a, b) => OUTLINE_COLLATOR.compare(a.sym.kind, b.sym.kind) || OUTLINE_COLLATOR.compare(a.sym.name, b.sym.name));
    }
    return list;
  });

  const currentIdx = $derived.by(() => {
    const line = ide.cursorInfo.line;
    let best = -1;
    for (let i = 0; i < displayedSymbols.length; i++) {
      const s = displayedSymbols[i].sym;
      if (line >= s.line && line <= Math.max(s.line, s.end_line)) best = i;
    }
    return best;
  });

  $effect(() => {
    const idx = currentIdx;
    if (tab !== 'structure' || idx < 0 || !scrollEl) return;
    queueMicrotask(() => {
      const row = scrollEl?.querySelector<HTMLElement>(`[data-outline-idx="${idx}"]`);
      row?.scrollIntoView({ block: 'nearest', behavior: scrollBehavior() });
    });
  });

  function jumpOutline(item: FlatSymbolNode): void {
    if (!ide.activePath) return;
    ide.jumpTo(ide.activePath, item.sym.line, 1);
    ideLayout.pane = 'editor';
  }

  async function focusOutlineIdx(nextIdx: number): Promise<void> {
    if (displayedSymbols.length === 0) return;
    const clamped = Math.max(0, Math.min(displayedSymbols.length - 1, nextIdx));
    activeFocusIdx = clamped;
    await tick();
    const btn = scrollEl?.querySelector<HTMLElement>(`[data-outline-idx="${clamped}"] .struct-row`);
    btn?.focus();
    btn?.scrollIntoView({ block: 'nearest', behavior: scrollBehavior() });
  }

  function onOutlineKeyDown(e: KeyboardEvent, idx: number): void {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      void focusOutlineIdx(idx + 1);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      void focusOutlineIdx(idx - 1);
    } else if (e.key === 'Home') {
      e.preventDefault();
      void focusOutlineIdx(0);
    } else if (e.key === 'End') {
      e.preventDefault();
      void focusOutlineIdx(displayedSymbols.length - 1);
    } else if (e.key === 'Enter' && !isImeComposing(e)) {
      e.preventDefault();
      const item = displayedSymbols[idx];
      if (item) jumpOutline(item);
    }
  }

  function symbolTone(kind: string): BadgeTone {
    const k = kind.toLowerCase();
    if (k.includes('func') || k.includes('method') || k === 'target') return 'info';
    if (k.includes('class') || k.includes('struct') || k.includes('interface') || k.includes('type')) {
      return 'accent';
    }
    if (k.includes('const') || k.includes('enum')) return 'ok';
    if (k === 'section' || k === 'document') return 'accent';
    return 'neutral';
  }

  function shortSymbolKind(kind: string): string {
    const k = kind.toLowerCase();
    if (k.includes('method') || k.includes('func')) return 'fn';
    if (k.includes('struct')) return 'struct';
    if (k.includes('interface')) return 'iface';
    if (k.includes('class')) return 'class';
    if (k.includes('type')) return 'type';
    if (k.includes('const')) return 'const';
    if (k.includes('field') || k.includes('prop') || k.includes('key') || k.includes('col')) return 'prop';
    if (k === 'target') return 'target';
    if (k === 'variable') return 'var';
    if (k === 'section') return 'group';
    if (k === 'document') return 'doc';
    // Jenkinsfile outline kinds (otto_jenkins::dsl::outline) read whole.
    if (k === 'pipeline' || k === 'parallel' || k === 'branch') return k;
    return kind.slice(0, 5);
  }

  function openSymbolMenu(e: MouseEvent, sym: IdeSymbolNode): void {
    const path = ide.activePath;
    if (!path) return;
    ctxMenu.show(e, [
      { label: 'Jump to symbol', icon: 'target', action: () => ide.jumpTo(path, sym.line, 1) },
      {
        label: 'Add to Agent context',
        icon: 'assistant',
        action: () => ideAgent.attachSymbol(path, sym, { openPanel: true }),
      },
    ]);
  }
</script>

{#if tab === 'structure'}
  <div class="sec-panel" role="tabpanel" id="ide-explorer-panel-structure" aria-labelledby="ide-explorer-tab-structure">
    {#if ide.activeTab && flatSymbols.length > 0}
      <div class="outline-bar">
        <input
          class="input outline-filter"
          type="search"
          dir="ltr"
          aria-label="Filter outline symbols"
          placeholder="Filter outline…"
          bind:value={outlineFilter}
          onkeydown={(e) => {
            if (e.key === 'Escape' && outlineFilter) {
              e.preventDefault();
              outlineFilter = '';
            } else if ((e.key === 'ArrowDown' || (e.key === 'Enter' && !isImeComposing(e))) && displayedSymbols.length > 0) {
              e.preventDefault();
              if (e.key === 'Enter' && displayedSymbols.length === 1) jumpOutline(displayedSymbols[0]);
              else void focusOutlineIdx(0);
            }
          }}
          data-testid="ide-outline-filter"
        />
        <div class="outline-sort" role="group" aria-label="Sort outline">
          {#each [['order', 'Order'], ['alpha', 'A–Z'], ['kind', 'Kind']] as [id, label] (id)}
            <button
              type="button"
              class="outline-sort-btn"
              class:is-on={outlineSort === id}
              aria-pressed={outlineSort === id}
              onclick={() => (outlineSort = id as OutlineSort)}
            >{label}</button>
          {/each}
        </div>
      </div>
    {/if}
    <div class="sec-scroll" bind:this={scrollEl}>
      {#if !ide.activeTab}
        <EmptyState headingLevel={2} icon="layers" title="No file open" body="Select a source file to inspect its classes, functions, keys, and columns." />
      {:else}
        <LoadState what="file outline" variant="compact" loading={ide.symbolsLoading} empty={flatSymbols.length === 0}>
          {#snippet emptyView()}
            <EmptyState headingLevel={2} icon="layers" title="No outline symbols" body="Symbols appear automatically for Go, TypeScript, Java, Rust, Python, Shell, Makefile, Markdown, JSON, YAML, TOML, .properties, INI and CSV files." />
          {/snippet}
          {#if displayedSymbols.length === 0}
            <div class="outline-empty-filter">
              <span class="dim">No symbols match “{outlineFilter.trim()}”.</span>
              <button type="button" class="btn small ghost" onclick={() => (outlineFilter = '')}>Clear</button>
            </div>
          {:else}
          <div class="sec-list">
            {#each displayedSymbols as item, idx (`${item.sym.name}:${item.sym.line}:${idx}`)}
              {@const isCurrent = idx === currentIdx}
              <div class="struct-line-wrap side-row" class:active={isCurrent} class:selected={isCurrent} style:--side-depth={outlineSort === 'order' ? item.depth : 0} data-outline-idx={idx}>
                <button
                  type="button"
                  class="struct-row side-row-main"
                  data-side-row
                  aria-current={isCurrent ? 'true' : undefined}
                  tabindex={idx === activeFocusIdx || (activeFocusIdx >= displayedSymbols.length && idx === 0) ? 0 : -1}
                  dir="ltr"
                  onfocus={() => (activeFocusIdx = idx)}
                  onclick={() => jumpOutline(item)}
                  onkeydown={(e) => onOutlineKeyDown(e, idx)}
                  oncontextmenu={(e) => openSymbolMenu(e, item.sym)}
                  use:rowMenu
                >
                  <Badge variant="outline" tone={symbolTone(item.sym.kind)} label={shortSymbolKind(item.sym.kind)} />
                  <span class="sec-name side-row-title">{item.sym.name}</span>
                  <span class="struct-line">:{item.sym.line}</span>
                </button>
                <button
                  type="button"
                  class="icon-btn struct-agent-btn reveal-on-hover"
                  aria-label="Add {item.sym.name} to Agent context"
                  title="Add to Agent context"
                  onclick={() => ide.activePath && ideAgent.attachSymbol(ide.activePath, item.sym, { openPanel: true })}
                  data-testid="ide-symbol-add-agent"
                >
                  <Icon name="assistant" size={12} />
                </button>
              </div>
            {/each}
          </div>
          {/if}
        </LoadState>
      {/if}
    </div>
  </div>
{:else}
  <div class="sec-panel" role="tabpanel" id="ide-explorer-panel-breakpoints" aria-labelledby="ide-explorer-tab-breakpoints">
    <IdeBreakpointsList />
  </div>
{/if}

<style>
  /* Rows are the shared side rows (app.css .side-row); the cursor's symbol is the selected one. */
  .sec-panel { display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; min-inline-size: 0; overflow: hidden; }
  .outline-bar { display: flex; flex-direction: column; gap: 4px; padding: 6px 8px; border-block-end: 1px solid var(--border); flex-shrink: 0; }
  .outline-filter { inline-size: 100%; block-size: 24px; font-size: var(--fs-xs); }
  .outline-sort { display: inline-flex; gap: 2px; }
  .outline-sort-btn {
    flex: 1; block-size: 20px; border: 1px solid var(--border); border-radius: var(--radius-s);
    background: var(--surface); color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer;
  }
  .outline-sort-btn:hover { background: var(--hover); color: var(--text); }
  .outline-sort-btn.is-on { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); font-weight: 500; }
  .outline-empty-filter { display: flex; align-items: center; gap: 8px; padding: 10px; font-size: var(--fs-xs); }
  .sec-scroll { flex: 1; min-block-size: 0; overflow-y: auto; overflow-x: hidden; }
  .sec-list { display: flex; flex-direction: column; }
  .sec-name { flex: 1; }
  .struct-row { gap: 6px; }
  .struct-agent-btn { flex: none; margin-inline-end: 4px; }
  .struct-line { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); flex-shrink: 0; }
</style>
