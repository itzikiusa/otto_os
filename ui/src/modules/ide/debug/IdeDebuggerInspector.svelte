<script lang="ts">
  // Frames & Threads + Variables & Watches inspector columns for `IdeDebuggerPanel`
  // (two list panes in the Debug tool window, on the shared rows).
  // Variables keep their expansion across steps (open state keyed by path and
  // re-applied after every stop) and mark values that changed since the last stop.
  import { onMount, untrack, type Snippet } from 'svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import PaneDivider from '../../../lib/components/PaneDivider.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import SideRow from '../../../lib/components/side/SideRow.svelte';
  import SideSection from '../../../lib/components/side/SideSection.svelte';
  import { loadPaneW, paneKey, paneStorage, type PaneRange } from '../../../lib/components/side/paneKeys';
  import { copyWithToast } from '../../../lib/clipboard';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { rowMenu } from '../../../lib/rowMenu';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { pushIdeNavLocation } from '../editor/ideEditorStoreBridge.svelte';
  import {
    ide,
    ideBasename,
    type IdeDebugSessionSnapshot,
    type IdeScope,
    type IdeStackFrame,
  } from '../ideStore.svelte';
  import { ideDockPrefs } from './ideDockPrefs.svelte';
  import IdeVarRows from './IdeVarRows.svelte';
  import { activeThreadTitle, FRAMES_PANE, threadOptionLabel } from './ideDebugPanelModel';
  import { selectDebugThread } from './ideDebugThread';
  import { collectValues, reexpandOpenPaths, VarChangeTracker } from './ideVarTree';
  import {
    evaluateWatchPauseFreshness,
    highlightBlockedLockOwners,
    extractThreadLockReports,
    type VariableSnapshotEntry,
  } from '../ideRunDebugSession';
  import {
    getWatchMeta,
    setWatchRetain,
    subscribeWatchMeta,
    toWatchExpressionItems,
  } from './ideWatchMeta';

  interface Props {
    dbg: IdeDebugSessionSnapshot;
    showFrames: boolean;
    showVariables: boolean;
    hasTrailingConsole: boolean;
    quickEvalSlot?: Snippet;
    /** A phone: a frame's variables are pushed over the Frames list (bound: the panel hides its console with them). */
    phoneOpen?: boolean;
    /** Callback exposing consecutive-stop variable snapshots to parent diagnostics (OT-17.11). */
    onvardiffchange?: (payload: {
      previousStopSeq: number;
      currentStopSeq: number;
      previousVariables: Record<string, VariableSnapshotEntry>;
      currentVariables: Record<string, VariableSnapshotEntry>;
    }) => void;
  }

  let {
    dbg,
    showFrames,
    showVariables,
    hasTrailingConsole,
    quickEvalSlot,
    phoneOpen = $bindable(false),
    onvardiffchange,
  }: Props = $props();

  // Frames is a list pane (the shared list range, FRAMES_PANE); Variables keeps its own wider range. Old keys read once.
  const VARS_PANE: PaneRange = { default: 340, min: 200, max: 680 };
  let framesW = $state(loadPaneW(paneStorage(), 'ide', 'dbgFrames', FRAMES_PANE, { w: 'otto.ide.dbgFramesW' }));
  let varsW = $state(loadPaneW(paneStorage(), 'ide', 'dbgVars', VARS_PANE, { w: 'otto.ide.dbgVarsW' }));
  /** Open scopes by NAME and open variables by PATH: both outlive a stop. */
  let openScopes = $state<Record<string, boolean>>({});
  let openPaths = $state<Record<string, boolean>>({});
  let loadingRefs = $state<Record<number, boolean>>({});
  let previousValues = $state.raw<Record<string, string>>({});
  let watchDraft = $state('');
  let watchFormOpen = $state(false);
  let watchInputEl = $state<HTMLInputElement>();
  let myCodeOnly = $state(false);
  let varFilter = $state('');
  let editingWatchId = $state<string | null>(null);
  let editingWatchDraft = $state('');
  let watchMetaRev = $state(0);
  function watchMetaForRow(id: string | undefined, expression: string) {
    void watchMetaRev;
    return getWatchMeta(id, expression);
  }
  onMount(() => subscribeWatchMeta(() => { watchMetaRev += 1; }));

  // OT-17.12: derive blocked lock highlights from live threads & output.
  const lockHighlights = $derived(
    highlightBlockedLockOwners(extractThreadLockReports(dbg.threads, dbg.output)),
  );
  const lockOwnerByThreadId = $derived.by(() => {
    const map = new Map<number, { ownerThreadId: number; ownerThreadName: string; lockLabel: string; deadlock: boolean }>();
    for (const h of lockHighlights) {
      for (const blockedId of h.blockedThreadIds) {
        map.set(blockedId, {
          ownerThreadId: h.ownerThreadId,
          ownerThreadName: h.ownerThreadName,
          lockLabel: h.lockLabel,
          deadlock: h.partOfDeadlockCycle,
        });
      }
    }
    return map;
  });

  // OT-17.16: watch pause freshness annotations keyed by watch id.
  const watchFreshnessById = $derived.by(() => {
    void watchMetaRev;
    const items = toWatchExpressionItems(ide.watches);
    const list = evaluateWatchPauseFreshness(items, dbg.stop_seq ?? 0, dbg.active_frame_id ?? null);
    return new Map(list.map((f) => [f.watchId, f]));
  });

  const projectRootPrefixes = $derived(
    ide.projectRoots.map((r) => {
      const clean = r.path.replace(/\/+$/, '');
      return clean ? `${clean}/` : '/';
    }),
  );

  function isMyCodeFrame(frame: IdeStackFrame): boolean {
    if (!frame.path) return false;
    const p = frame.path;
    if (p.includes('/node_modules/') || p.includes('/site-packages/') || p.includes('/.cargo/') || p.includes('/go/pkg/mod/')) return false;
    if (projectRootPrefixes.length === 0) return true;
    for (let i = 0; i < projectRootPrefixes.length; i++) {
      if (p.startsWith(projectRootPrefixes[i])) return true;
    }
    return false;
  }

  const visibleFrames = $derived(
    myCodeOnly ? dbg.stack_frames.filter(isMyCodeFrame) : dbg.stack_frames,
  );
  const hiddenFrameCount = $derived(dbg.stack_frames.length - visibleFrames.length);

  function startEditWatch(w: (typeof ide.watches)[number]): void {
    editingWatchId = w.id;
    editingWatchDraft = w.expression;
  }

  function commitEditWatch(w: (typeof ide.watches)[number]): void {
    const next = editingWatchDraft.trim();
    editingWatchId = null;
    if (!next || next === w.expression) return;
    ide.removeWatch(w.id);
    ide.addWatch(next);
  }

  const phone = $derived(viewport.navDrawer);
  const isPaused = $derived(dbg.state === 'paused');
  const scopeKey = (s: IdeScope): string => `${s.name}:${s.variables_reference}`;
  const frameName = $derived(dbg.stack_frames.find((f) => f.id === dbg.active_frame_id)?.name ?? '');
  /** Changes on every stop (DAP references are per stop) and on frame selection. */
  const stopKey = $derived(isPaused ? `${dbg.id}:${dbg.stop_seq ?? 0}:${dbg.scopes.map((s) => s.variables_reference).join(',')}` : '');
  const known = (ref: number) => ide.expandedVariables[ref];

  // After each stop: open the first scope the first time, then re-open every
  // open path breadth-first (capped), so `order → items` stays expanded.
  let reexpandedFor = '';
  $effect(() => {
    const key = stopKey;
    if (!key) return;
    const scopes = dbg.scopes;
    untrack(() => {
      if (reexpandedFor === key) return;
      reexpandedFor = key;
      const first = scopes[0];
      if (first && openScopes[first.name] === undefined) openScopes = { ...openScopes, [first.name]: true };
      void reexpandOpenPaths(scopes, openScopes, openPaths, known, async (ref) => {
        loadingRefs = { ...loadingRefs, [ref]: true };
        try { return await ide.expandVariables(ref); }
        finally { loadingRefs = { ...loadingRefs, [ref]: false }; }
      }).catch(() => {});
    });
  });

  // Values by `frame|path`, rotated into "previous" when the stop changes.
  const tracker = new VarChangeTracker();
  let lastTrackedStop = '';
  let lastTrackedStopSeq = 0;
  let prevStopSeq = 0;
  const visibleValues = $derived(collectValues(dbg.scopes, openScopes, openPaths, known));
  $effect(() => {
    const key = stopKey;
    const vals = visibleValues;
    const fn = frameName;
    const curSeq = dbg.stop_seq ?? 0;
    if (!key) return;
    untrack(() => {
      const prefixed: Record<string, string> = {};
      for (const [p, v] of Object.entries(vals)) prefixed[`${fn}|${p}`] = v;
      tracker.observe(key, prefixed);
      if (lastTrackedStop !== key) {
        if (lastTrackedStop && lastTrackedStopSeq > 0) prevStopSeq = lastTrackedStopSeq;
        lastTrackedStop = key;
        lastTrackedStopSeq = curSeq;
        previousValues = tracker.previous;
      }
      if (onvardiffchange && prevStopSeq > 0) {
        const toMap = (rec: Record<string, string>): Record<string, VariableSnapshotEntry> => {
          const out: Record<string, VariableSnapshotEntry> = {};
          for (const [k, v] of Object.entries(rec)) {
            const label = k.includes('|') ? k.slice(k.indexOf('|') + 1) : k;
            const cleanPath = label.split('␟').join('/');
            const name = cleanPath.split('/').pop() ?? cleanPath;
            out[cleanPath] = { name, value: v };
          }
          return out;
        };
        onvardiffchange({
          previousStopSeq: prevStopSeq,
          currentStopSeq: curSeq,
          previousVariables: toMap(tracker.previous),
          currentVariables: toMap(prefixed),
        });
      }
    });
  });

  function isChanged(path: string, value: string): boolean {
    const k = `${frameName}|${path}`;
    return Object.prototype.hasOwnProperty.call(previousValues, k) && previousValues[k] !== value;
  }

  function previousValueFor(path: string): string | undefined {
    const k = `${frameName}|${path}`;
    return Object.prototype.hasOwnProperty.call(previousValues, k) ? previousValues[k] : undefined;
  }

  function setOpen(path: string, open: boolean): void {
    openPaths = { ...openPaths, [path]: open };
  }

  async function toggleScope(s: IdeScope): Promise<void> {
    const next = !openScopes[s.name];
    openScopes = { ...openScopes, [s.name]: next };
    const ref = s.variables_reference;
    if (!next || ref <= 0 || ide.expandedVariables[ref] || loadingRefs[ref]) return;
    loadingRefs = { ...loadingRefs, [ref]: true };
    try { await ide.expandVariables(ref); }
    finally { loadingRefs = { ...loadingRefs, [ref]: false }; }
  }

  function onSelectFrame(frame: IdeStackFrame): void {
    phoneOpen = true;
    void ide.selectFrame(frame.id, dbg.active_thread_id ?? undefined);
    if (frame.path) {
      if (ide.activePath) pushIdeNavLocation(ide.activePath, ide.cursorInfo.line, ide.cursorInfo.col);
      void ide.openFile(frame.path, { line: frame.line, col: frame.column ?? 1, preview: false });
    }
  }

  /** The Frames pane's thread scope: a menu-button picker (redesign.md "HeaderChrome"), not a native select. */
  function pickThread(e: MouseEvent): void {
    const ctx = { id: dbg.active_thread_id, reason: isPaused ? dbg.stopped_reason : null };
    // The thread only: the daemon picks that thread's top frame (a frame id of
    // the current thread does not exist on another one).
    ctxMenu.show(e, dbg.threads.map((th) => {
      const lockInfo = lockOwnerByThreadId.get(th.id);
      const baseLabel = threadOptionLabel(th, ctx);
      const label = lockInfo
        ? `${baseLabel} · blocked by #${lockInfo.ownerThreadId} (${lockInfo.ownerThreadName})`
        : baseLabel;
      return {
        label,
        checked: th.id === (dbg.active_thread_id ?? dbg.threads[0]?.id),
        action: () => void selectDebugThread(th.id),
      };
    }), { filter: dbg.threads.length > 8, filterPlaceholder: 'Find a thread' });
  }

  function onAddWatch(e: SubmitEvent): void {
    e.preventDefault();
    const expr = watchDraft.trim();
    if (!expr) return;
    ide.addWatch(expr);
    watchDraft = '';
    watchFormOpen = false;
  }

  async function openWatchForm(): Promise<void> {
    watchFormOpen = true;
    await Promise.resolve();
    watchInputEl?.focus();
  }

  function onWatchBlur(): void {
    if (!watchDraft.trim()) watchFormOpen = false;
  }

  const variablesMenu = (): MenuItem[] => [
    { label: 'Watches', checked: ideDockPrefs.dbgShowWatches, action: () => ideDockPrefs.toggleWatches() },
  ];
  const watchMenu = (w: (typeof ide.watches)[number]): MenuItem[] => [
    { label: 'Copy Value', icon: 'copy', action: () => void copyWithToast(w.error || w.value, w.expression) },
    { label: 'Remove Watch', icon: 'trash', action: () => ide.removeWatch(w.id) },
  ];

  const showWatchForm = $derived(watchFormOpen || ide.watches.length === 0);
</script>

<!-- Two list panes inside the Debug tool window: Frames (the processes of a
     js-debug session, the thread picker, the frames) and Variables (scopes as
     tree nodes, the Watches section, quick evaluate at the foot). On a desktop
     they are standalone ListPanes side by side (the page's list is the
     explorer); a phone pushes: the frames are the list; a tapped frame shows
     the variables (and the console after them) with "‹ Frames". -->
{#snippet framesList()}
    <ListPane name="Frames" count={visibleFrames.length}>
      {#snippet filterRow()}
        <div class="dbg-frames-tools">
          {#if dbg.threads.length > 1}
            {@const cur = dbg.threads.find((th) => th.id === (dbg.active_thread_id ?? dbg.threads[0]?.id)) ?? dbg.threads[0]}
            <button type="button" class="btn small ghost dbg-thread-select" dir="ltr" aria-haspopup="menu" aria-label="Active thread: {cur.name}" title={activeThreadTitle(dbg.threads, { id: dbg.active_thread_id, reason: isPaused ? dbg.stopped_reason : null })} onclick={pickThread} data-testid="ide-debug-thread-select">
              <span class="ellipsis">{threadOptionLabel(cur, { id: dbg.active_thread_id, reason: isPaused ? dbg.stopped_reason : null })}</span><Icon name="chevronDown" size={12} />
            </button>
          {:else if dbg.threads.length === 1}
            <span class="dbg-thread-one mono dim" dir="ltr" title={threadOptionLabel(dbg.threads[0], { id: dbg.active_thread_id, reason: isPaused ? dbg.stopped_reason : null })}>{dbg.threads[0].name}</span>
          {/if}
          {#if dbg.stack_frames.length > 0}
            <button
              type="button"
              class="dbg-mini-toggle"
              class:is-on={myCodeOnly}
              aria-pressed={myCodeOnly}
              title="Show only frames from this project"
              onclick={() => (myCodeOnly = !myCodeOnly)}
              data-testid="ide-debug-my-code-toggle"
            >My code</button>
          {/if}
        </div>
      {/snippet}
      {#if dbg.targets?.length}
        <SideSection title="Processes" count={dbg.targets.length} testid="ide-debug-targets">
          {#each dbg.targets as t (t.id)}
            <div class="side-row dbg-target" title={t.error ? `${t.name}: not attached: ${t.error}` : t.name}>
              <span class="side-row-main">
                <span class="side-row-text"><span class="side-row-title mono" dir="ltr">{t.name}</span></span>
                <span class="side-row-trailing" class:is-error={!!t.error}>{t.error ? 'not attached' : t.paused ? 'paused' : 'running'}</span>
              </span>
            </div>
          {/each}
        </SideSection>
      {/if}
      {#if dbg.stack_frames.length === 0}
        <p class="dbg-muted">{isPaused ? 'No stack frames reported.' : 'Pause execution or hit a breakpoint to inspect stack frames.'}</p>
      {:else if visibleFrames.length === 0}
        <div class="dbg-muted-box">
          <p class="dbg-muted">No project frames ({hiddenFrameCount} library hidden).</p>
          <button type="button" class="btn small ghost" onclick={() => (myCodeOnly = false)}>Show all frames</button>
        </div>
      {:else}
        {#each visibleFrames as frame (frame.id)}
          {@const sel = dbg.active_frame_id === frame.id}
          <div class="side-row" class:two-line={!!frame.path} class:selected={sel}>
            <button
              type="button"
              class="side-row-main dbg-frame"
              data-side-row
              aria-current={sel ? 'true' : undefined}
              title={frame.path ? `${frame.name} — ${frame.path}:${frame.line}` : frame.name}
              onclick={() => onSelectFrame(frame)}
            >
              <span class="side-row-text">
                <span class="side-row-title mono" dir="ltr">{frame.name}</span>
                {#if frame.path}<span class="side-row-meta mono" dir="ltr">{ideBasename(frame.path)}:{frame.line}</span>{/if}
              </span>
            </button>
          </div>
        {/each}
        {#if myCodeOnly && hiddenFrameCount > 0}
          <div class="dbg-hidden-frames">
            <button type="button" class="btn small ghost" onclick={() => (myCodeOnly = false)}>
              Show {hiddenFrameCount} library {hiddenFrameCount === 1 ? 'frame' : 'frames'}
            </button>
          </div>
        {/if}
      {/if}
    </ListPane>
{/snippet}
{#snippet varsList()}
    <ListPane name="Variables" menu={variablesMenu}>
      {#snippet searchRow()}
        {#if dbg.scopes.length > 0}
          <div class="input-group dbg-var-filter">
            <Icon name="search" size={12} />
            <input
              type="search"
              dir="ltr"
              aria-label="Filter variables"
              placeholder="Filter variables…"
              bind:value={varFilter}
              onkeydown={(e) => { if (e.key === 'Escape' && varFilter) { e.preventDefault(); varFilter = ''; } }}
              data-testid="ide-debug-var-filter"
            />
          </div>
        {/if}
      {/snippet}
      <div role="list" aria-label="Variables">
        {#if dbg.scopes.length === 0}
          <p class="dbg-muted">{isPaused ? 'No variable scopes in this frame.' : 'Variables populate when paused at a breakpoint.'}</p>
        {:else}
          {#each dbg.scopes as scope (scopeKey(scope))}
            {@const isOpen = Boolean(openScopes[scope.name])}
            {@const vars = ide.expandedVariables[scope.variables_reference] ?? []}
            <div role="listitem">
              <SideRow title={scope.name} expanded={isOpen} ontoggle={() => void toggleScope(scope)} onclick={() => void toggleScope(scope)}>
                {#snippet trailing()}{#if scope.expensive}expensive{/if}{/snippet}
              </SideRow>
              {#if isOpen}
                {#if loadingRefs[scope.variables_reference] && vars.length === 0}
                  <div class="dbg-var-empty dim"><span class="spinner" style="--spinner-size: 12px" aria-hidden="true"></span><span>Inspecting scope…</span></div>
                {:else if vars.length === 0}
                  <div class="dbg-var-empty dim">No variables in {scope.name}</div>
                {:else}
                  <div role="list" aria-label={`${scope.name} variables`}>
                    <IdeVarRows vars={vars} root={scope.name} parentRef={scope.variables_reference} {openPaths} onsetopen={setOpen} changed={isChanged} previousValue={previousValueFor} filter={varFilter} depth={1} />
                  </div>
                {/if}
              {/if}
            </div>
          {/each}
        {/if}

        {#if ideDockPrefs.dbgShowWatches}
          <div role="listitem">
            <SideSection title="Watches" count={ide.watches.length} foldable={false}>
              {#snippet actions()}
                {#if ide.watches.length > 0}
                  <button type="button" class="icon-btn" aria-label="Refresh watches" title="Refresh watches" disabled={!isPaused} onclick={() => void ide.refreshWatches(true)}><Icon name="refresh" size={12} /></button>
                {/if}
                {#if !showWatchForm}
                  <button type="button" class="icon-btn" aria-label="Add watch" title="Add watch" onclick={() => void openWatchForm()} data-testid="ide-debug-add-watch"><Icon name="plus" size={12} /></button>
                {/if}
              {/snippet}
              {#if showWatchForm}
                <form class="dbg-inline-form" onsubmit={onAddWatch}>
                  <input bind:this={watchInputEl} class="input dbg-inline-input" type="text" dir="ltr" aria-label="Add watch expression" placeholder="Add watch expression…" bind:value={watchDraft} onblur={onWatchBlur} />
                  <button type="submit" class="btn small" disabled={!watchDraft.trim()}><Icon name="plus" size={12} /><span>Watch</span></button>
                </form>
              {/if}
              {#each ide.watches as w (w.id)}
                {@const meta = watchMetaForRow(w.id, w.expression)}
                {@const fresh = watchFreshnessById.get(w.id)}
                <div class="side-row has-acts reveal-host" data-testid="ide-debug-watch-row">
                  {#if editingWatchId === w.id}
                    <form class="dbg-inline-form dbg-watch-edit-form" onsubmit={(e) => { e.preventDefault(); commitEditWatch(w); }}>
                      <input
                        class="input dbg-inline-input mono"
                        type="text"
                        dir="ltr"
                        aria-label="Edit watch expression"
                        bind:value={editingWatchDraft}
                        onkeydown={(e) => { if (e.key === 'Escape') { e.preventDefault(); editingWatchId = null; } }}
                        onblur={() => commitEditWatch(w)}
                      />
                    </form>
                  {:else}
                    <input
                      type="checkbox"
                      class="dbg-watch-retain"
                      checked={meta.selectedToRetain}
                      aria-label={`Retain watch ${w.expression} across debug restarts`}
                      title={meta.selectedToRetain ? 'Retained across restarts (uncheck to clear on restart)' : 'Cleared on restart (check to retain)'}
                      onchange={(e) => setWatchRetain(w.id, w.expression, (e.currentTarget as HTMLInputElement).checked)}
                      data-testid="ide-watch-retain-toggle"
                    />
                    <button
                      type="button"
                      class="side-row-main dbg-watch-main"
                      data-side-row
                      title={`${w.error || w.value}${fresh?.badgeLabel ? ` (${fresh.badgeLabel})` : ''} (double-click to edit)`}
                      onclick={(e) => ctxMenu.showAt(e.currentTarget as HTMLElement, watchMenu(w))}
                      ondblclick={() => startEditWatch(w)}
                      oncontextmenu={(e) => { e.preventDefault(); ctxMenu.show(e, watchMenu(w)); }}
                      use:rowMenu
                    >
                      <span class="dbg-var-name mono" dir="ltr">{w.expression}</span>
                      <span class="dim">=</span>
                      {#if w.error}
                        <span class="dbg-watch-err mono ellipsis" dir="ltr">{w.error}</span>
                      {:else}
                        <span class="dbg-var-val mono ellipsis" dir="ltr">{w.value}</span>
                      {/if}
                      {#if fresh?.badgeLabel}
                        <Badge tone="warn" variant="outline" label={fresh.badgeLabel} title={fresh.tooltip} testid="ide-watch-prior-pause-badge" />
                      {/if}
                      {#if meta.deferredReason}
                        <Badge tone="info" variant="outline" label="Deferred" title={meta.deferredReason} testid="ide-watch-deferred-badge" />
                      {/if}
                      {#if w.var_type}<span class="side-row-trailing mono" dir="ltr">{w.var_type}</span>{/if}
                    </button>
                    <button
                      type="button"
                      class="icon-btn reveal-on-hover"
                      tabindex="-1"
                      aria-label={`Remove watch ${w.expression}`}
                      title="Remove watch"
                      onclick={() => ide.removeWatch(w.id)}
                    >
                      <Icon name="x" size={12} />
                    </button>
                    <button type="button" class="icon-btn side-row-more" tabindex="-1" aria-label={`Watch ${w.expression} actions`} title="More" onclick={(e) => ctxMenu.showAt(e.currentTarget as HTMLElement, watchMenu(w), { align: 'end' })}>
                      <Icon name="more" size={14} />
                    </button>
                  {/if}
                </div>
              {/each}
            </SideSection>
          </div>
        {/if}
      </div>
    </ListPane>
    {#if quickEvalSlot}{@render quickEvalSlot()}{/if}
{/snippet}

{#if phone}
  <!-- A phone: Frames is the list of a ListDetail nested in the tool window; a
       tapped frame pushes the variables with "‹ Frames" in the page header
       (the one Back). Hidden frames (⋯) leave the variables alone. -->
  <ListDetail module="ide" pane="dbgFrames" name="Frames" open={phoneOpen} onback={() => (phoneOpen = false)} empty={!showFrames}>
    {#snippet list()}
      <section class="dbg-col is-fill" aria-label="Threads and call stack" data-testid="ide-debug-frames-pane">{@render framesList()}</section>
    {/snippet}
    {#if showVariables}
      <section class="dbg-col is-fill is-stacked" aria-label="Variables and watches" data-testid="ide-debug-variables-pane">{@render varsList()}</section>
    {/if}
  </ListDetail>
{:else}
  {#if showFrames}
    {@const fillFrames = !showVariables && !hasTrailingConsole}
    <section class="dbg-col" class:is-fill={fillFrames} style:inline-size={!fillFrames ? `${framesW}px` : undefined} aria-label="Threads and call stack" data-testid="ide-debug-frames-pane">
      {@render framesList()}
    </section>
    {#if showVariables || hasTrailingConsole}
      <PaneDivider bind:width={framesW} storageKey={paneKey('ide', 'dbgFrames', 'w')} min={FRAMES_PANE.min} max={FRAMES_PANE.max} defaultWidth={FRAMES_PANE.default} label="Resize Frames" />
    {/if}
  {/if}
  {#if showVariables}
    {@const fillVars = !hasTrailingConsole}
    <section class="dbg-col" class:is-fill={fillVars} style:inline-size={!fillVars ? `${varsW}px` : undefined} aria-label="Variables and watches" data-testid="ide-debug-variables-pane">
      {@render varsList()}
    </section>
    {#if hasTrailingConsole}
      <PaneDivider bind:width={varsW} storageKey={paneKey('ide', 'dbgVars', 'w')} min={VARS_PANE.min} max={VARS_PANE.max} defaultWidth={VARS_PANE.default} label="Resize Variables" />
    {/if}
  {/if}
{/if}

<style>
  .dbg-col { display: flex; flex-direction: column; flex-shrink: 0; min-block-size: 0; min-inline-size: 160px; }
  .dbg-col.is-fill { flex: 1; flex-shrink: 1; }
  .dbg-col.is-stacked { flex: 1 0 auto; inline-size: 100%; min-block-size: 50%; }
  .dbg-col :global(.side-list) { flex: 1; block-size: auto; }
  .dbg-thread-select { max-inline-size: 100%; flex: 1; min-inline-size: 0; }
  .dbg-frames-tools { display: flex; align-items: center; gap: 4px; inline-size: 100%; min-inline-size: 0; }
  .dbg-mini-toggle {
    display: inline-flex; align-items: center; block-size: 20px; padding-inline: 6px;
    border: 1px solid var(--border); border-radius: var(--radius-s);
    background: var(--surface); color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer; white-space: nowrap; flex-shrink: 0;
  }
  .dbg-mini-toggle:hover { background: var(--hover); color: var(--text); }
  .dbg-mini-toggle.is-on { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); }
  .dbg-muted-box { display: flex; flex-direction: column; align-items: flex-start; gap: 4px; padding: 8px; }
  .dbg-hidden-frames { padding: 4px 8px; }
  .dbg-var-filter { block-size: 24px; inline-size: 100%; font-size: var(--fs-xs); }
  .dbg-watch-edit-form { flex: 1; padding: 2px 4px; }
  .dbg-thread-one { display: block; font-size: var(--fs-xs); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; padding-inline: 8px; }
  .dbg-muted { margin: 0; padding: 12px 8px; font-size: var(--fs-s); color: var(--text-dim); }
  .dbg-target .side-row-main { cursor: default; }
  .dbg-target .is-error { color: var(--danger); }
  .dbg-var-name { color: var(--accent-text); font-size: var(--fs-s); flex-shrink: 0; }
  .dbg-var-val { flex: 1; min-inline-size: 0; color: var(--text); font-size: var(--fs-s); }
  .dbg-watch-main { gap: 4px; }
  .dbg-watch-retain { margin-inline-start: 6px; flex-shrink: 0; cursor: pointer; }
  .dbg-var-empty { display: flex; align-items: center; gap: 6px; padding-block: 4px; padding-inline: 32px 8px; font-size: var(--fs-xs); }
  .dbg-inline-form { display: flex; align-items: center; gap: 6px; padding: 4px 8px; }
  .dbg-inline-input { flex: 1; min-inline-size: 0; block-size: 24px; font-size: var(--fs-xs); }
  .dbg-watch-err { flex: 1; color: var(--danger); font-size: var(--fs-s); }
</style>
