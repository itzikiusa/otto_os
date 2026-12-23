<script lang="ts">
  import { createRafCoalescer } from '../../lib/rafCoalesce';
  // Collapsible, height-resizable (120px..85vh), maximizable IDE Bottom Tool Dock
  // hosting the open tool panel under a title row. Its tabs sit in the page's bottom row
  // (editor/IdeStatusStrip); `ideDockModel` decides which. Closed, it stays mounted out of
  // sight: it also arms DB Watch and follows the project.
  // `stack` (a phone's Tools, picked from ⋯ › a tool window): open, fills the
  // content, no resizer, Terminal first, and picking a tab never writes the
  // workbench's persisted "dock open" preference; its chevron goes back to
  // the editor.
  import { setContext, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { startMouseDrag } from '../../lib/dragCursor';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { ideDbWatchPort } from '../../lib/uiCommands/ideDbWatchPort';
  import {
    loadPaneWidth,
    paneResizer,
    RESIZE_TITLE_VERTICAL,
    savePaneWidth,
  } from '../../lib/paneResizer';
  import { ideDockPrefs } from './debug/ideDockPrefs.svelte';
  import { consoleHooks } from './console/ideConsoleOpen';
  import { ideDbWatch } from './dbwatch/ideDbWatchState.svelte';
  import { ideGit } from './git/ideGitController.svelte';
  import { ideDockModel } from './ideDockModel.svelte';
  import { ideDockTabMemory } from './ideDockTabs.svelte';
  import { ide } from './ideStore.svelte';
  import { dockMaxFor, ideLayout } from './shell/ideLayout.svelte';

  const IdeDbWatchPanelLazy = lazyComponent(() => import('./dbwatch/IdeDbWatchPanel.svelte'));
  const IdeDevicesPanelLazy = lazyComponent(() => import('./devices/IdeDevicesPanel.svelte'));
  const IdeDebuggerPanelLazy = lazyComponent(() => import('./IdeDebuggerPanel.svelte'));
  const IdeFindDockPanelLazy = lazyComponent(() => import('./search/IdeFindDockPanel.svelte'));
  const IdeGitToolPanelLazy = lazyComponent(() => import('./git/IdeGitToolPanel.svelte'));
  const IdeProblemsPanelLazy = lazyComponent(() => import('./IdeProblemsPanel.svelte'));
  const IdeRunPanelLazy = lazyComponent(() => import('./IdeRunPanel.svelte'));
  const IdeTerminalPanelLazy = lazyComponent(() => import('./IdeTerminalPanel.svelte'));
  const IdeUsagesPanelLazy = lazyComponent(() => import('./debug/IdeUsagesPanel.svelte'));
  const IdePythonConsoleLazy = lazyComponent(() => import('./console/IdePythonConsole.svelte'));
  const IdeSqlPanelLazy = lazyComponent(() => import('./sql/IdeSqlPanel.svelte'));
  const IdeMacroPanelLazy = lazyComponent(() => import('./rust/IdeMacroPanel.svelte'));
  const IdeServicesPanelLazy = lazyComponent(() => import('./services/IdeServicesPanel.svelte'));
  const IdeGoOptPanelLazy = lazyComponent(() => import('./goopt/IdeGoOptPanel.svelte'));

  interface Props {
    defaultHeight?: number;
    stack?: boolean;
    /** Stacked and the Tools pane is the one showing. */
    stackShowing?: boolean;
  }
  let { defaultHeight = 300, stack = false, stackShowing = false }: Props = $props();
  const open = $derived(stack || ide.bottomDockOpen);
  const dockVisible = $derived(open && (!stack || stackShowing));

  setContext('ide-dock-visible', () => dockVisible);

  const LS_DOCK_H = 'otto_ide_dock_h';
  const DOCK_MIN = 120;

  let winH = $state(typeof window !== 'undefined' ? window.innerHeight : 900);
  // The column the dock shares with the editor: the dock never takes more
  // than it minus room for a few editor lines (a short window — a phone on
  // its side — used to get a 300 px dock in a 230 px column, no editor left).
  let colH = $state(0);
  let shellEl: HTMLElement | undefined = $state();
  $effect(() => {
    const col = shellEl?.parentElement;
    if (!col || typeof ResizeObserver === 'undefined') return;
    const scheduleColH = createRafCoalescer(() => { const h = col.clientHeight; if (h !== colH) colH = h; });
    const ro = new ResizeObserver(scheduleColH);
    ro.observe(col);
    return () => { scheduleColH.cancel(); ro.disconnect(); };
  });
  const dockMax = $derived(dockMaxFor(colH, winH, DOCK_MIN));
  const maxTargetH = $derived(Math.min(dockMax, Math.max(460, Math.round(winH * 0.78))));

  let dockHeight = $state(loadPaneWidth(LS_DOCK_H, 300, DOCK_MIN, 760));

  const effectiveHeight = $derived(
    Math.max(DOCK_MIN, Math.min(dockMax, ideDockModel.maximized ? maxTargetH : dockHeight)),
  );
  const activeDockTab = $derived(ideDockModel.active);

  $effect(() => {
    void ide.target.root;
    void ide.projectRoots.length;
    untrack(() => ideGit.syncVisibleRoots({ probeAll: false }));
  });

  // A Python console in use follows the project: the old project's kernel stops.
  $effect(() => {
    void ide.target.root;
    untrack(() => consoleHooks.sync?.());
  });

  // The agent-debug `db` command and every Stop read this same watch.
  $effect(() => ideDbWatchPort.bind(ideDbWatch));

  // DB Watch arms and follows debug sessions / runs from here (the dock is always
  // mounted), so it works while the Debug tab is the one showing.
  $effect(() => {
    const d = ide.collabIsGuest ? null : ide.activeDebug;
    const r = ide.activeRun;
    const ctx = {
      root: ide.target.root,
      debug: d ? { id: d.id, state: d.state, stop_seq: d.stop_seq } : null,
      run: r ? { id: r.id, status: r.status } : null,
    };
    untrack(() => ideDbWatch.follow({ ...ctx, activeFile: ide.activePath, additionalRoots: ide.additionalRoots }));
  });

  $effect(() => {
    const cur = activeDockTab;
    if (ideDockPrefs.isDockTabHidden(cur)) {
      ideDockPrefs.ensureDockTabVisible(cur);
    }
    // Opened from ⌘K, ⋯, a shortcut or a debug run: an on-demand tab stays for the session.
    untrack(() => ideDockTabMemory.markUsed(cur));
  });

  function setDockHeight(next: number): void {
    ideDockModel.maximized = false;
    dockHeight = Math.max(DOCK_MIN, Math.min(dockMax, Math.round(next)));
    savePaneWidth(LS_DOCK_H, dockHeight);
  }

  function resetDockHeight(): void {
    ideDockModel.maximized = false;
    dockHeight = Math.max(DOCK_MIN, Math.min(dockMax, defaultHeight));
    savePaneWidth(LS_DOCK_H, dockHeight);
  }

  function startDockDrag(e: MouseEvent): void {
    const startY = e.clientY;
    const startH = effectiveHeight;
    ideDockModel.maximized = false;
    startMouseDrag(e, {
      cursor: 'row-resize',
      onMove: (ev) => {
        const delta = startY - ev.clientY;
        dockHeight = Math.max(DOCK_MIN, Math.min(dockMax, Math.round(startH + delta)));
      },
      onEnd: () => savePaneWidth(LS_DOCK_H, dockHeight),
    });
  }

  // The stacked Tools pane opens on the terminal unless a run, debug session
  // or problem list is what the person was last looking at.
  let stackTabChosen = false;
  $effect(() => {
    if (!stackShowing || stackTabChosen) return;
    stackTabChosen = true;
    untrack(() => {
      if (!ide.activeRun && !ide.activeDebug && ide.activeBottomTab === 'run') ide.activeBottomTab = 'terminal';
    });
  });

</script>

<svelte:window onresize={() => (winH = window.innerHeight)} />

<section
  bind:this={shellEl}
  class="dock-shell"
  class:is-open={open}
  class:stack
  hidden={!dockVisible}
  aria-label="IDE bottom tool dock"
  data-testid="ide-bottom-dock"
  style:block-size={open && !stack ? `${effectiveHeight}px` : undefined}
>
  {#if open && !stack}
    <div
      class="dock-resizer"
      role="separator"
      aria-label="Resize IDE bottom dock"
      title={RESIZE_TITLE_VERTICAL}
      data-testid="ide-dock-resizer"
      use:paneResizer={{
        value: effectiveHeight,
        min: DOCK_MIN,
        max: dockMax,
        orientation: 'horizontal',
        invert: true,
        text: (v) => `${Math.round(v)} pixels tall`,
        onChange: setDockHeight,
        onReset: resetDockHeight,
        onDragStart: startDockDrag,
      }}
    ></div>
  {/if}

  {#if stack}
    <div class="dock-header">
      <Tabs tabs={ideDockModel.tabs} value={activeDockTab} onchange={ideDockModel.select} label="IDE tool panels" idBase="ide-dock" size="s" testid="ide-dock-tabs">
        {#snippet trailing()}
          <button type="button" class="icon-btn dock-act" aria-label="More panels" title="More panels" aria-haspopup="menu" onclick={ideDockModel.openMenu} data-testid="ide-dock-view-menu">
            <Icon name="more" size={12} />
          </button>
          <button type="button" class="icon-btn dock-act" aria-label="Back to the editor" title="Back to the editor" onclick={() => (ideLayout.pane = 'editor')} data-testid="ide-dock-close-tools">
            <Icon name="chevronDown" size={13} />
          </button>
        {/snippet}
      </Tabs>
    </div>
  {:else if open}
    <div class="dock-title">
      <h2>{ideDockModel.title.name}</h2>
      <span class="dock-detail">{ideDockModel.title.detail}</span>
      {@render ideDockModel.titleTools?.()}
      <button type="button" class="icon-btn dock-act" aria-label="Close panel" title="Close panel" onclick={() => ide.toggleBottomDock(false)} data-testid="ide-dock-close">
        <Icon name="x" size={12} />
      </button>
    </div>
  {/if}

  {#if open}
    <div
      class="dock-body"
      role="tabpanel"
      id="ide-dock-panel-{activeDockTab}"
      aria-labelledby="ide-dock-tab-{activeDockTab}"
    >
      {#if activeDockTab === 'debug'}
        <LazyMount lazy={IdeDebuggerPanelLazy} what="the debugger" variant="panel" />
      {:else if activeDockTab === 'run'}
        <LazyMount lazy={IdeRunPanelLazy} what="run & tests" variant="panel" />
      {:else if activeDockTab === 'git'}
        <LazyMount lazy={IdeGitToolPanelLazy} what="the Git tool window" variant="panel" />
      {:else if activeDockTab === 'problems'}
        <LazyMount lazy={IdeProblemsPanelLazy} what="the problems list" variant="panel" />
      {:else if activeDockTab === 'usages'}
        <LazyMount lazy={IdeUsagesPanelLazy} what="the usages panel" variant="panel" />
      {:else if activeDockTab === 'find'}
        <LazyMount lazy={IdeFindDockPanelLazy} what="find in path results" variant="panel" />
      {:else if activeDockTab === 'dbwatch'}
        <LazyMount lazy={IdeDbWatchPanelLazy} what="the database watch panel" variant="panel" />
      {:else if activeDockTab === 'devices'}
        <LazyMount lazy={IdeDevicesPanelLazy} what="mobile simulators & emulators" variant="panel" />
      {:else if activeDockTab === 'terminal'}
        <LazyMount lazy={IdeTerminalPanelLazy} what="the terminal" variant="panel" />
      {:else if activeDockTab === 'console'}
        <LazyMount lazy={IdePythonConsoleLazy} what="the Python console" variant="panel" />
      {:else if activeDockTab === 'sql'}
        <LazyMount lazy={IdeSqlPanelLazy} what="the SQL results" variant="panel" />
      {:else if activeDockTab === 'services'}
        <LazyMount lazy={IdeServicesPanelLazy} what="the services list" variant="panel" />
      {:else if activeDockTab === 'macro'}
        <LazyMount lazy={IdeMacroPanelLazy} what="the macro expansion" variant="panel" />
      {:else if activeDockTab === 'goopt'}
        <LazyMount lazy={IdeGoOptPanelLazy} what="Go optimization" variant="panel" />
      {/if}
    </div>
  {/if}
</section>

<style>
  .dock-shell {
    position: relative; display: flex; flex-direction: column; flex-shrink: 0;
    min-inline-size: 0; border-block-start: 1px solid var(--border); background: var(--surface);
  }
  .dock-shell.is-open { max-block-size: 85%; min-block-size: 120px; }
  .dock-resizer { position: absolute; inset-block-start: -3px; inset-inline-start: 0; inset-inline-end: 72px; block-size: 5px; cursor: row-resize; z-index: var(--z-sticky); }
  .dock-resizer::after { content: ''; position: absolute; inset-block-start: 3px; inset-inline: 0; block-size: 2px; background: transparent; transition: background var(--dur-fast) ease-out; }
  .dock-resizer:hover::after, .dock-resizer:focus-visible::after { background: var(--accent-text); }
  .dock-header { flex-shrink: 0; min-inline-size: 0; block-size: 32px; min-block-size: 32px; max-block-size: 32px; overflow: hidden; }
  .dock-header :global(.otabs) { block-size: 32px; min-block-size: 32px; }
  .dock-title { flex: none; display: flex; align-items: center; gap: 8px; block-size: 32px; padding-inline: 14px 6px; }
  .dock-title h2 { margin: 0; font-size: var(--fs-s); font-weight: 600; white-space: nowrap; }
  .dock-detail { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-xs); color: var(--text-dim); }
  .dock-act { block-size: 22px; inline-size: 22px; }
  @media (pointer: coarse) { .dock-title { block-size: 40px; } .dock-title .dock-act { block-size: var(--hit-min); inline-size: var(--hit-min); } }
  .dock-body { flex: 1; min-block-size: 0; min-inline-size: 0; display: flex; flex-direction: column; overflow: hidden; }
  /* Honor the native hidden state as the lazy stylesheet takes over from
     browser defaults. Keep the terminal mounted across pane switches. */
  .dock-shell[hidden] { display: none; }
  .dock-shell.stack.is-open { flex: 1; block-size: 100%; max-block-size: none; }
  /* Stacked: 44 px touch tabs whose underline is the row's bottom edge (no dead band under
     it); the header grows instead of clipping when the ⋯ wraps under a strip that overflows
     (the strip itself fades at the edge that hides a tab). */
  .dock-shell.stack .dock-header { block-size: auto; min-block-size: 44px; max-block-size: none; }
  .dock-shell.stack .dock-header :global(.otabs) { block-size: auto; min-block-size: 44px; }
  .dock-shell.stack .dock-header :global(.otab) { min-block-size: 44px; }
  .dock-shell.stack .dock-act { block-size: var(--hit-min); inline-size: var(--hit-min); }
  /* A phone's Tools: ONE row — the tabs scroll (with their fade) and ⋯ / back to the editor stay at its end. */
  .dock-shell.stack .dock-header :global(.otabs.wrap-trailing) { flex-wrap: nowrap; }
  .dock-shell.stack .dock-header :global(.otabs.wrap-trailing .otabs-row) { flex-basis: auto; }
</style>
