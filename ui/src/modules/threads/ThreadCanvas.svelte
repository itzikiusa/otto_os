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
  import { threads } from './threadsStore.svelte';

  interface Props {
    onstartroom: (sessionId: string) => void;
  }
  let { onstartroom }: Props = $props();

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

  const panes = $derived(threads.paneIds);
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

  const effectiveMode = $derived.by(() => {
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
    startMouseDrag(e, {
      cursor: 'col-resize',
      onMove: (ev) => {
        const frac = rtl
          ? ((rect.right - ev.clientX) / rect.width) * 100
          : ((ev.clientX - rect.left) / rect.width) * 100;
        setRatio(frac);
      },
    });
  }
</script>

{#snippet pane(id: string, focused: boolean, multiPane: boolean)}
  <ThreadPane paneId={id} {focused} {multiPane} {onstartroom} />
{/snippet}

<div class="tc-root">
{#if showPaneStrip}
<LazyMount lazy={PaneStrip} what="the pane strip" quiet props={{ paneIds: viewport.isPhone ? (threads.focusedSessionId ? [threads.focusedSessionId] : panes.slice(0, 1)) : panes, focusedId: threads.focusedSessionId, phone: viewport.isPhone }} />
{/if}
<div
  class="tc-canvas"
  class:single={effectiveMode === 'single'}
  class:split={effectiveMode === 'split'}
  class:grid={effectiveMode === 'grid'}
  data-layout={effectiveMode}
  data-testid="threads-canvas"
  bind:this={splitContainer}
>
  {#if effectiveMode === 'single' && panes[0]}
    <div class="tc-single-slot">
      {@render pane(panes[0], true, false)}
    </div>
  {:else if effectiveMode === 'split'}
    <div class="tc-split-slot" style:flex="0 0 calc({splitRatio}% - 5px)">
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

    <div class="tc-split-slot tc-split-end">
      {#if panes[1]}
        {@render pane(panes[1], threads.focusedSessionId === panes[1], true)}
      {:else}
        <div class="tc-empty-slot" data-testid="threads-split-picker">
          <div class="tc-slot-card">
            <Icon name="split" size={24} />
            <h3>Pick a second thread for Split</h3>
            <p>Watch two agents work side-by-side or relay findings between them.</p>
            {#if availableToAdd.length > 0}
              <div class="tc-pick-list">
                {#each availableToAdd.slice(0, 5) as cand (cand.id)}
                  <button
                    type="button"
                    class="btn small tc-pick-btn"
                    data-testid="threads-add-{cand.id}"
                    onclick={() => threads.openBeside(cand.id)}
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
    {#each panes as id (id)}
      <div class="tc-grid-cell">
        {@render pane(id, threads.focusedSessionId === id, panes.length > 1)}
      </div>
    {/each}
    {#if panes.length < 4}
      <div class="tc-grid-cell tc-empty-slot" data-testid="threads-grid-picker">
        <div class="tc-slot-card">
          <Icon name="grid" size={24} />
          <h3>Add a thread ({panes.length}/4)</h3>
          {#if availableToAdd.length > 0}
            <div class="tc-pick-list">
              {#each availableToAdd.slice(0, 4) as cand (cand.id)}
                <button
                  type="button"
                  class="btn small tc-pick-btn"
                  data-testid="threads-add-{cand.id}"
                  onclick={() => threads.openBeside(cand.id)}
                >
                  {#if hasProviderIcon(cand.provider)}
                    <ProviderIcon provider={cand.provider} size={13} />
                  {/if}
                  <span class="ellipsis" dir="auto">{cand.title}</span>
                </button>
              {/each}
            </div>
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
    grid-template-columns: repeat(2, minmax(0, 1fr));
    grid-template-rows: repeat(2, minmax(0, 1fr));
    gap: 8px;
  }
  .tc-grid-cell {
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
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
      overflow-y: auto;
    }
  }
</style>
