<script lang="ts">
  import { onMount } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import { startMouseDrag } from '../../lib/dragCursor';
  import { paneResizer, RESIZE_TITLE } from '../../lib/paneResizer';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { councilOf } from './runtime/council';
  import { mcpServersSheet } from './runtime/mcpServersSheet.svelte';
  import { paneMessage } from './runtime/paneMessage.svelte';
  import { addCandidates } from './runtime/paneStrip';
  import { runtimeThreads } from './runtime/runtimeThreads.svelte';
  import ThreadPane from './ThreadPane.svelte';
  import { threadOrigin } from './threadOrigins';
  import { isThreadSession } from './threadsHelpers';
  import { threadsChrome } from './threadsChrome.svelte';
  import { threads } from './threadsStore.svelte';

  interface Props {
    reading: boolean;
    onstartroom: (sessionId: string) => void;
  }
  let { reading, onstartroom }: Props = $props();

  // The strip and its "Message every pane…" sheet only matter with several panes or a
  // council: their code loads after the page, not with it.
  const PaneStrip = lazyComponent(() => import('./runtime/PaneStrip.svelte'));
  const PaneMessageSheet = lazyComponent(() => import('./runtime/PaneMessageSheet.svelte'));
  const McpServersSheet = lazyComponent(() => import('./runtime/RuntimeMcpServers.svelte'));

  // Register ThreadCanvas as a host for paneMessage so `paneMessage.ask(...)`
  // opens PaneMessageSheet on demand instead of falling back to promptText.
  onMount(() => {
    paneMessage.hosts += 1;
    return () => {
      paneMessage.hosts -= 1;
      paneMessage.done(null);
    };
  });

  let splitContainer = $state<HTMLDivElement | null>(null);
  const splitRatio = $derived(threads.splitRatio);
  const gridColRatio = $derived(threadsChrome.gridColRatio);
  const gridRowRatio = $derived(threadsChrome.gridRowRatio);
  let slotFilter = $state('');
  let dragSourceId = $state<string | null>(null);
  let dragOverId = $state<string | null>(null);

  // A phone gets a seat switcher, never four stacked timelines. Preserve
  // the saved grid so rotating back to a larger canvas restores it.
  const compactCouncil = $derived.by(() => {
    if (!viewport.isPhone && !viewport.isShort) return null;
    const id = threads.focusedSessionId;
    if (!id) return null;
    const group = councilOf(runtimeThreads.get(id))?.id;
    return group && threads.paneIds.includes(id) &&
      threads.paneIds.every((other) => councilOf(runtimeThreads.get(other))?.id === group) ? id : null;
  });
  const panes = $derived(compactCouncil ? [compactCouncil] : threads.paneIds);
  const zoomedId = $derived(
    panes.length > 1 && threadsChrome.zoomedPaneId && panes.includes(threadsChrome.zoomedPaneId)
      ? (threads.focusedSessionId && panes.includes(threads.focusedSessionId)
          ? threads.focusedSessionId
          : threadsChrome.zoomedPaneId)
      : null,
  );
  const hasCouncil = $derived(
    panes.some((id) => councilOf(runtimeThreads.get(id)) !== null) ||
      (threads.focusedSessionId ? councilOf(runtimeThreads.get(threads.focusedSessionId)) !== null : false),
  );
  const showPaneStrip = $derived(panes.length > 1 || hasCouncil);
  // Terminal and runtime threads alike: needs you first, then working, then recent.
  const availableToAdd = $derived(
    addCandidates(
      [...ws.sessions.filter((s) => isThreadSession(s)), ...runtimeThreads.rows().filter((s) => threadOrigin(s) === 'main')],
      panes,
      (id) => ws.needsYou[id] === true || runtimeThreads.get(id)?.status === 'awaiting_permission',
    ),
  );
  const filteredToAdd = $derived.by(() => {
    const q = slotFilter.trim().toLowerCase();
    if (!q) return availableToAdd;
    return availableToAdd.filter(
      (s) =>
        s.title.toLowerCase().includes(q) ||
        s.provider.toLowerCase().includes(q) ||
        (s.cwd ?? '').toLowerCase().includes(q),
    );
  });

  const effectiveMode = $derived.by(() => {
    if (zoomedId || compactCouncil) return 'single';
    if (threads.layoutMode === 'grid' || panes.length >= 3) return 'grid';
    if (threads.layoutMode === 'split' || panes.length === 2) return 'split';
    return 'single';
  });

  function setRatio(pct: number): void {
    threads.setSplitRatio(pct);
  }

  function startSplitDrag(e: MouseEvent): void {
    if (e.button !== 0 || !splitContainer) return;
    const rect = splitContainer.getBoundingClientRect();
    if (rect.width <= 0) return;
    const rtl = getComputedStyle(splitContainer).direction === 'rtl';
    let raf = 0;
    let pending: number | null = null;
    startMouseDrag(e, {
      cursor: 'col-resize',
      onMove: (ev) => {
        let frac = rtl
          ? ((rect.right - ev.clientX) / rect.width) * 100
          : ((ev.clientX - rect.left) / rect.width) * 100;
        if (!ev.altKey && Math.abs(frac - 50) < 2) frac = 50;
        pending = frac;
        if (!raf) {
          raf = requestAnimationFrame(() => {
            raf = 0;
            if (pending !== null) setRatio(pending);
          });
        }
      },
      onEnd: () => {
        if (raf) cancelAnimationFrame(raf);
        if (pending !== null) setRatio(pending);
      },
    });
  }

  function startGridDrag(axis: 'col' | 'row', e: MouseEvent): void {
    if (e.button !== 0 || !splitContainer) return;
    const rect = splitContainer.getBoundingClientRect();
    const size = axis === 'col' ? rect.width : rect.height;
    if (size <= 0) return;
    const rtl = axis === 'col' && getComputedStyle(splitContainer).direction === 'rtl';
    let raf = 0;
    let pending: number | null = null;
    const apply = (v: number): void =>
      axis === 'col' ? threadsChrome.setGridColRatio(v) : threadsChrome.setGridRowRatio(v);
    startMouseDrag(e, {
      cursor: axis === 'col' ? 'col-resize' : 'row-resize',
      onMove: (ev) => {
        let frac =
          axis === 'col'
            ? rtl
              ? ((rect.right - ev.clientX) / size) * 100
              : ((ev.clientX - rect.left) / size) * 100
            : ((ev.clientY - rect.top) / size) * 100;
        if (!ev.altKey && Math.abs(frac - 50) < 2) frac = 50;
        pending = frac;
        if (!raf) {
          raf = requestAnimationFrame(() => {
            raf = 0;
            if (pending !== null) apply(pending);
          });
        }
      },
      onEnd: () => {
        if (raf) cancelAnimationFrame(raf);
        if (pending !== null) apply(pending);
      },
    });
  }

  // Council Sync scroll: mirror relative scroll position across visible pane scrollers.
  $effect(() => {
    const el = splitContainer;
    if (!el || !hasCouncil || !threadsChrome.syncScroll || panes.length < 2 || zoomedId) return;
    let syncing = false;
    let raf = 0;
    const onScroll = (e: Event): void => {
      if (syncing) return;
      const src = e.target;
      if (!(src instanceof HTMLElement) || !src.classList.contains('rt-scroll')) return;
      const max = src.scrollHeight - src.clientHeight;
      const ratio = max > 0 ? src.scrollTop / max : 0;
      if (raf) cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => {
        raf = 0;
        syncing = true;
        for (const other of el.querySelectorAll<HTMLElement>('.rt-scroll')) {
          if (other === src) continue;
          const omax = other.scrollHeight - other.clientHeight;
          if (omax > 0) other.scrollTop = Math.round(ratio * omax);
        }
        requestAnimationFrame(() => {
          syncing = false;
        });
      });
    };
    el.addEventListener('scroll', onScroll, true);
    return () => {
      if (raf) cancelAnimationFrame(raf);
      el.removeEventListener('scroll', onScroll, true);
    };
  });

  function handlePaneDrop(targetId: string): void {
    if (dragSourceId && dragSourceId !== targetId) {
      threads.swapPanes(dragSourceId, targetId);
    }
    dragSourceId = null;
    dragOverId = null;
  }
</script>

{#snippet pane(id: string, focused: boolean, multiPane: boolean)}
  <ThreadPane
    paneId={id}
    {focused}
    {multiPane}
    {onstartroom}
    zoomed={zoomedId === id}
    ontogglezoom={panes.length > 1 ? () => threadsChrome.toggleZoomPane(id) : undefined}
    dragOver={dragOverId === id && dragSourceId !== id}
    onpanedragstart={(src) => (dragSourceId = src)}
    onpanedragover={(over) => (dragOverId = over)}
    onpanedrop={handlePaneDrop}
    onpanedragend={() => { dragSourceId = null; dragOverId = null; }}
  />
{/snippet}

<div class="tc-root">
{#if showPaneStrip && !reading}
<LazyMount lazy={PaneStrip} what="the pane strip" quiet props={{ paneIds: viewport.isPhone ? (threads.focusedSessionId ? [threads.focusedSessionId] : panes.slice(0, 1)) : panes, focusedId: threads.focusedSessionId, phone: viewport.isPhone || !!compactCouncil }} />
{/if}
<div
  class="tc-canvas"
  class:reading
  class:single={effectiveMode === 'single'}
  class:split={effectiveMode === 'split'}
  class:grid={effectiveMode === 'grid'}
  style:--tc-grid-cols={effectiveMode === 'grid' ? `calc(${gridColRatio}% - 5px) 10px minmax(0, 1fr)` : undefined}
  style:--tc-grid-rows={effectiveMode === 'grid' ? `calc(${gridRowRatio}% - 5px) 10px minmax(0, 1fr)` : undefined}
  data-layout={effectiveMode}
  data-testid="threads-canvas"
  bind:this={splitContainer}
>
  {#if zoomedId}
    <div class="tc-single-slot">
      {@render pane(zoomedId, true, true)}
    </div>
  {:else if effectiveMode === 'single' && panes[0]}
    <div class="tc-single-slot">
      {@render pane(panes[0], true, false)}
    </div>
  {:else if effectiveMode === 'split'}
    <div class="tc-split-slot" class:readingSlot={threads.focusedSessionId === panes[0]} style:flex="0 0 calc({splitRatio}% - 5px)">
      {#if panes[0]}
        {@render pane(panes[0], threads.focusedSessionId === panes[0], panes.length > 1)}
      {/if}
    </div>

    <div
      class="tc-splitter"
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize split threads"
      title={RESIZE_TITLE}
      data-testid="threads-split-divider"
      use:paneResizer={{
        value: splitRatio,
        min: 25,
        max: 75,
        step: 2,
        bigStep: 10,
        onChange: setRatio,
        onReset: () => setRatio(50),
        onDragStart: startSplitDrag,
        text: (v) => `${Math.round(v)}%`,
      }}
    ></div>

    <div class="tc-split-slot tc-split-end" class:readingSlot={threads.focusedSessionId === panes[1]}>
      {#if panes[1]}
        {@render pane(panes[1], threads.focusedSessionId === panes[1], true)}
      {:else}
        <div class="tc-empty-slot" data-testid="threads-split-picker">
          <div class="tc-slot-card">
            <Icon name="split" size={24} />
            <h3>Pick a second thread for Split</h3>
            <p>Watch two agents work side-by-side or relay findings between them.</p>
            {#if availableToAdd.length > 4}
              <input
                type="search"
                class="tc-slot-search"
                dir="auto"
                aria-label="Filter threads to add"
                placeholder="Filter threads…"
                bind:value={slotFilter}
              />
            {/if}
            {#if filteredToAdd.length > 0}
              <div class="tc-pick-list">
                {#each filteredToAdd.slice(0, 6) as cand (cand.id)}
                  <button
                    type="button"
                    class="btn small tc-pick-btn"
                    data-testid="threads-add-{cand.id}"
                    onclick={() => { slotFilter = ''; threads.openBeside(cand.id); }}
                  >
                    {#if hasProviderIcon(cand.provider)}
                      <ProviderIcon provider={cand.provider} size={13} />
                    {:else}
                      <Icon name="terminal" size={13} />
                    {/if}
                    <span class="ellipsis" dir="auto">{cand.title}</span>
                  </button>
                {/each}
              </div>
            {:else if slotFilter.trim()}
              <p class="tc-no-match">No matching threads.</p>
            {/if}
            <button
              type="button"
              class="btn small primary"
              onclick={() => threads.startNewThread({ workspaceId: ws.currentId })}
            >
              <Icon name="plus" size={12} /> Start new thread
            </button>
          </div>
        </div>
      {/if}
    </div>
  {:else}
    {#each panes as id, i (id)}
      <div class="tc-grid-cell tc-gc-{i}" class:readingSlot={threads.focusedSessionId === id}>
        {@render pane(id, threads.focusedSessionId === id, panes.length > 1)}
      </div>
    {/each}
    {#if panes.length < 4}
      <div class="tc-grid-cell tc-gc-{panes.length} tc-empty-slot" data-testid="threads-grid-picker">
        <div class="tc-slot-card">
          <Icon name="grid" size={24} />
          <h3>Add a thread ({panes.length}/4)</h3>
          {#if availableToAdd.length > 4}
            <input
              type="search"
              class="tc-slot-search"
              dir="auto"
              aria-label="Filter threads to add"
              placeholder="Filter threads…"
              bind:value={slotFilter}
            />
          {/if}
          {#if filteredToAdd.length > 0}
            <div class="tc-pick-list">
              {#each filteredToAdd.slice(0, 5) as cand (cand.id)}
                <button
                  type="button"
                  class="btn small tc-pick-btn"
                  data-testid="threads-add-{cand.id}"
                  onclick={() => { slotFilter = ''; threads.openBeside(cand.id); }}
                >
                  {#if hasProviderIcon(cand.provider)}
                    <ProviderIcon provider={cand.provider} size={13} />
                  {/if}
                  <span class="ellipsis" dir="auto">{cand.title}</span>
                </button>
              {/each}
            </div>
          {:else if slotFilter.trim()}
            <p class="tc-no-match">No matching threads.</p>
          {/if}
          <button
            type="button"
            class="btn small"
            onclick={() => threads.startNewThread({ workspaceId: ws.currentId })}
          >
            <Icon name="plus" size={12} /> New thread
          </button>
        </div>
      </div>
    {/if}
    <div
      class="tc-splitter tc-grid-splitter-v"
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize grid columns"
      title={RESIZE_TITLE}
      use:paneResizer={{
        value: gridColRatio,
        min: 25,
        max: 75,
        step: 2,
        bigStep: 10,
        onChange: (v) => threadsChrome.setGridColRatio(v),
        onReset: () => threadsChrome.setGridColRatio(50),
        onDragStart: (e) => startGridDrag('col', e),
        text: (v) => `${Math.round(v)}%`,
      }}
    ></div>
    <div
      class="tc-splitter tc-grid-splitter-h"
      role="separator"
      aria-orientation="horizontal"
      aria-label="Resize grid rows"
      title={RESIZE_TITLE}
      use:paneResizer={{
        value: gridRowRatio,
        min: 25,
        max: 75,
        step: 2,
        bigStep: 10,
        onChange: (v) => threadsChrome.setGridRowRatio(v),
        onReset: () => threadsChrome.setGridRowRatio(50),
        onDragStart: (e) => startGridDrag('row', e),
        text: (v) => `${Math.round(v)}%`,
      }}
    ></div>
  {/if}
</div>
</div>
{#if paneMessage.req}
<LazyMount lazy={PaneMessageSheet} what="the message sheet" quiet />
{/if}
{#if mcpServersSheet.id}
<LazyMount lazy={McpServersSheet} what="the MCP server list" quiet />
{/if}

<style>
  /* Keep panes mounted so each composer, selection and source tab survives a
     return to the working layout. The focused conversation owns the stage. */
  .tc-root .tc-canvas.reading { display: flex; --read-col: 72ch; }
  .tc-canvas.reading :is(.tc-grid-cell, .tc-split-slot) { flex: 1 !important; }
  .tc-canvas.reading :is(.tc-grid-cell, .tc-split-slot):not(.readingSlot),
  .tc-canvas.reading .tc-splitter, .tc-canvas.reading :global(.tp-head) { display: none; }
  .tc-canvas.reading :global(.rt-user) {
    border-inline-start: 2px solid var(--accent-solid);
    padding-inline-start: var(--sp-2);
    margin-inline-start: calc(-1 * var(--sp-2));
  }
  .tc-root {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .tc-canvas {
    flex: 1 1 0;
    min-width: 0;
    min-height: 0;
    padding: 8px;
    background: var(--bg);
    box-sizing: border-box;
  }
  .tc-canvas.single {
    display: flex;
    padding: 0;
  }
  .tc-single-slot {
    animation: otto-fade-in var(--dur-enter) var(--ease-out);
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
  }
  .tc-single-slot :global(.tp-pane) {
    flex: 1;
    border: 0;
    border-radius: 0;
  }
  .tc-canvas.split {
    display: flex;
    align-items: stretch;
    gap: 0;
  }
  .tc-split-slot {
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .tc-split-end {
    flex: 1 1 0;
  }
  .tc-splitter {
    flex: none;
    position: relative;
    z-index: var(--z-sticky);
    inline-size: 10px;
    cursor: col-resize;
    touch-action: none;
  }
  .tc-splitter::after {
    content: '';
    position: absolute;
    inset-block: 8px;
    inset-inline: 4px;
    border-radius: 999px;
    background: var(--separator);
  }
  .tc-splitter:hover::after,
  .tc-splitter:focus-visible::after {
    inset-inline: 3px;
    background: var(--accent-line-strong);
  }
  .tc-splitter:focus-visible {
    outline: none;
  }
  .tc-canvas.grid {
    display: grid;
    grid-template-columns: var(--tc-grid-cols, repeat(2, minmax(0, 1fr)));
    grid-template-rows: var(--tc-grid-rows, repeat(2, minmax(0, 1fr)));
    gap: 0;
  }
  .tc-gc-0 { grid-column: 1; grid-row: 1; }
  .tc-gc-1 { grid-column: 3; grid-row: 1; }
  .tc-gc-2 { grid-column: 1; grid-row: 3; }
  .tc-gc-3 { grid-column: 3; grid-row: 3; }
  .tc-grid-splitter-v { grid-column: 2; grid-row: 1 / 4; inline-size: 10px; block-size: auto; }
  .tc-grid-splitter-h { grid-column: 1 / 4; grid-row: 2; inline-size: auto; block-size: 10px; cursor: row-resize; }
  .tc-grid-splitter-h::after { inset-block: 4px; inset-inline: 8px; }
  .tc-grid-splitter-h:hover::after,
  .tc-grid-splitter-h:focus-visible::after { inset-block: 3px; inset-inline: 8px; }
  .tc-grid-cell {
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .tc-slot-search {
    width: 100%;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
  }
  .tc-slot-search:focus {
    outline: none;
    border-color: var(--accent-line-strong);
  }
  .tc-no-match {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tc-empty-slot {
    display: flex;
    align-items: center;
    justify-content: center;
    border: 1px dashed var(--border-strong);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: 16px;
  }
  .tc-slot-card {
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    gap: 8px;
    max-width: 280px;
    color: var(--text-dim);
  }
  .tc-slot-card h3 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .tc-slot-card p {
    margin: 0;
    font-size: var(--fs-xs);
    line-height: 1.5;
  }
  .tc-pick-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
    width: 100%;
  }
  .tc-pick-btn {
    width: 100%;
    justify-content: flex-start;
  }
  /* Panda 0.3.86 "calmer thread switching": the thread view fades in once
     when it opens (not on every switch — the pane is not remounted); reduced
     motion skips it via the app-wide override. */
  @media (max-width: 640px) {
    .tc-canvas.split {
      flex-direction: column;
      gap: 8px;
    }
    .tc-split-slot {
      flex: 1 1 0 !important;
    }
    .tc-splitter {
      display: none;
    }
    .tc-canvas.grid {
      grid-template-columns: minmax(0, 1fr);
      /* The desktop 2×2 rows would squash the first two panes. */
      grid-template-rows: none;
      grid-auto-rows: minmax(260px, 1fr);
      gap: 8px;
      overflow-y: auto;
    }
    .tc-gc-0, .tc-gc-1, .tc-gc-2, .tc-gc-3 { grid-column: auto; grid-row: auto; }
    .tc-grid-splitter-v, .tc-grid-splitter-h { display: none; }
  }
</style>
