<script lang="ts">
  // Full DAP Debugger panel: ONE calm toolbar row (execution controls, status
  // + paused location, view switch, and a ⋯ for everything else), Tabbed vs
  // Split layout, one inline failure card with a next step, and a Debug
  // Console that reads like a terminal (stitched lines, evaluations in time).
  import { onMount, untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { api } from '../../lib/api/client';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { idePreferences } from '../../lib/idePreferences.svelte';
  import { pollWhileVisible } from '../../lib/poll';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { viewport } from '../../lib/stores/viewport.svelte';
  import type { BadgeTone } from '../../lib/status';
  import {
    ide,
    ideBasename,
    type IdeDebugSessionSnapshot,
  } from './ideStore.svelte';
  import { ideAgent } from './store/ideAgentController.svelte';
  import { ideDebugLaunch } from './store/ideDebugLaunch.svelte';
  import {
    areIdeBreakpointsMuted,
    toggleIdeBreakpointsMuted,
  } from './editor/ideEditorStoreBridge.svelte';
  import { ideLayout } from './shell/ideLayout.svelte';
  import { ideChordLabel, ideKeymapPresetOf, ideShortcutChords, type IdeShortcutId } from './shell/ideShortcuts';
  import IdeConsoleView, { type ConsoleLineInput } from './debug/IdeConsoleView.svelte';
  import IdeDebugDiagnosticsStrip from './debug/IdeDebugDiagnosticsStrip.svelte';
  import IdeDebugErrorCard from './debug/IdeDebugErrorCard.svelte';
  import IdeAgentStoppedDriving from './agentDebug/IdeAgentStoppedDriving.svelte';
  import IdeDebuggerInspector from './debug/IdeDebuggerInspector.svelte';
  import { openBreakpointsList } from './debug/ideBreakpointsNav.svelte';
  import { lastOutputSeq, OutputSeqTracker, stitchOutput } from './debug/ideConsoleModel';
  import { chordAria, debugErrorCard, withKeyHint } from './debug/ideDebugPanelModel';
  import IdeDebugSessionSwitcher from './debug/IdeDebugSessionSwitcher.svelte';
  import { isEndedDebug } from './debug/ideDebugSessions';
  import { selectDebugThread } from './debug/ideDebugThread';
  import {
    annotateDbWatchVisibility, deriveDbWatchTxContext,
    extractThreadLockReports,
    linkLogLineToStop,
    type AdapterBreakpointResponse,
    type LogStopLink,
    type VariableSnapshotEntry,
  } from './ideRunDebugSession';
  import { setWatchRetain, subscribeWatchMeta, toWatchExpressionItems } from './debug/ideWatchMeta';
  import { createPauseHistory } from './debug/idePauseHistory.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  import { ideDockPrefs } from './debug/ideDockPrefs.svelte';
  import { ideCollabNotices } from './store/ideCollabNotices.svelte';
  import { ideDbWatch } from './dbwatch/ideDbWatchState.svelte';
  import IdeDbWatchStrip from './dbwatch/IdeDbWatchStrip.svelte';
  import { lowLevel } from './debug/ideLowLevel.svelte';
  import { hotSwapRun } from './debug/ideHotSwapState.svelte';

  const SUBTAB_KEY = 'otto.ide.debugSubTab';
  let activeSubTab = $state<'debugger' | 'console'>(lsGet(SUBTAB_KEY) === 'console' ? 'console' : 'debugger');
  $effect(() => lsSet(SUBTAB_KEY, activeSubTab));
  let replInput = $state('');
  let replHistory = $state.raw<string[]>([]);
  let historyIdx = $state(-1);
  let evaluating = $state(false);
  /** Console position of evaluations on daemons that don't send `seq`. */
  let replAt = $state<Record<string, number>>({});
  /** A session failure the person dismissed (by session id). */
  let dismissedErrorFor = $state('');
  let diagnosticsOpen = $state(false);
  let watchMetaRev = $state(0);
  let varDiffState = $state.raw<{
    previousStopSeq: number;
    currentStopSeq: number;
    previousVariables: Record<string, VariableSnapshotEntry>;
    currentVariables: Record<string, VariableSnapshotEntry>;
  }>({ previousStopSeq: 0, currentStopSeq: 0, previousVariables: {}, currentVariables: {} });
  const dbg = $derived(ide.activeDebug);
  const compact = $derived(ideLayout.stack);
  // A phone: the Frames list is the tool until a frame is opened (the inspector pushes;
  // the console goes with the variables).
  let framesPushed = $state(false);
  const consoleHidden = $derived(viewport.navDrawer && ideDockPrefs.dbgShowFrames && !framesPushed);

  // Output chunks → lines. Sequence numbers come from the daemon (`seq`), else
  // from a client counter that follows the window as the daemon trims it.
  // Memoize by output signature so stepping/variable inspection when stdout is
  // unchanged skips `stitchOutput` and avoids re-allocating console lines.
  const seqTracker = new OutputSeqTracker();
  let dbgConsoleMemo = {
    id: '',
    len: 0,
    firstSeq: undefined as number | undefined,
    lastSeqVal: undefined as number | undefined,
    lastText: undefined as string | undefined,
    lastSeq: 0,
    lines: [] as readonly ConsoleLineInput[],
  };
  const dbgConsoleState = $derived.by(() => {
    const id = dbg?.id ?? '';
    const out = dbg?.output ?? [];
    const len = out.length;
    const firstSeq = len > 0 ? out[0]?.seq : undefined;
    const lastEntry = len > 0 ? out[len - 1] : undefined;
    const lastSeqVal = lastEntry?.seq;
    const lastText = lastEntry?.text;
    if (
      dbgConsoleMemo.id === id &&
      dbgConsoleMemo.len === len &&
      dbgConsoleMemo.firstSeq === firstSeq &&
      dbgConsoleMemo.lastSeqVal === lastSeqVal &&
      dbgConsoleMemo.lastText === lastText
    ) {
      return dbgConsoleMemo;
    }
    const seqs = seqTracker.next(id, out);
    const stitched: readonly ConsoleLineInput[] = stitchOutput(out, seqs);
    const lastSeq = seqs.length > 0 ? seqs[seqs.length - 1] : 0;
    dbgConsoleMemo = { id, len, firstSeq, lastSeqVal, lastText, lastSeq, lines: stitched };
    return dbgConsoleMemo;
  });
  const consoleLines = $derived<readonly ConsoleLineInput[]>(dbgConsoleState.lines);
  const lastSeq = $derived(dbgConsoleState.lastSeq);
  const replEntries = $derived.by(() => {
    const src = ide.replEntries;
    if (src.length === 0) return src;
    let needsMap = false;
    for (let i = 0; i < src.length; i++) {
      if (typeof src[i].afterSeq !== 'number' && replAt[src[i].id] !== undefined) {
        needsMap = true;
        break;
      }
    }
    if (!needsMap) return src;
    return src.map((e) => (typeof e.afterSeq === 'number' || replAt[e.id] === undefined ? e : { ...e, afterSeq: replAt[e.id] }));
  });
  const consoleCount = $derived(consoleLines.length + ide.replEntries.length);
  const latestRepl = $derived(
    ide.replEntries.length > 0 ? ide.replEntries[ide.replEntries.length - 1] : null,
  );
  // "Apply code changes" rebuilding: the program can't be resumed, paused or stepped meanwhile.
  const swapping = $derived(hotSwapRun.busy);
  const isPaused = $derived(dbg?.state === 'paused' && !swapping);
  const isRunning = $derived(dbg?.state === 'running' || dbg?.state === 'starting');
  const isLive = $derived(Boolean(dbg && dbg.state !== 'terminated' && dbg.state !== 'error'));
  const liveCount = $derived(ide.debugSessions.filter((s) => !isEndedDebug(s)).length);
  // Debug All: the step line, loaded only for a run of several steps.
  const hasSteps = $derived((dbg?.steps?.length ?? 0) > 1);
  const canSkipStep = $derived(Boolean(isLive && dbg?.steps?.some((s) => s.state === 'pending')));
  const hotSwapReady = $derived(dbg?.state === 'paused' || dbg?.state === 'running');
  const stepsView = $derived(hasSteps ? import('./debug/IdeDebugSteps.svelte') : null);
  // Memory / Disassembly (LLDB adapters that advertise readMemory / disassemble).
  const lowLevelOn = $derived(
    (lowLevel.view === 'memory' && Boolean(dbg?.supports_read_memory))
    || (lowLevel.view === 'disassembly' && Boolean(dbg?.supports_disassemble)),
  );
  const lowLevelView = $derived(lowLevelOn ? import('./debug/IdeLowLevelView.svelte') : null);


  const errorCard = $derived.by(() => {
    const card = debugErrorCard(ideDebugLaunch.startError, dbg && dbg.id !== dismissedErrorFor ? dbg : null);
    return card;
  });

  const statusBadge = $derived.by((): { label: string; tone: BadgeTone; live: boolean } => {
    if (!dbg) return { label: 'Inactive', tone: 'neutral', live: false };
    if (swapping) return { label: 'Applying code changes', tone: 'info', live: true };
    if (dbg.state === 'paused') {
      // A Pause needs no reason; a breakpoint, step or exception says which.
      const why = dbg.stopped_reason && dbg.stopped_reason !== 'pause' ? ` · ${dbg.stopped_reason}` : '';
      return { label: `Paused${why}`, tone: 'warn', live: false };
    }
    if (dbg.state === 'running') return { label: 'Running', tone: 'info', live: true };
    if (dbg.state === 'starting') return { label: 'Starting', tone: 'info', live: true };
    if (dbg.state === 'error') return { label: 'Error', tone: 'bad', live: false };
    return { label: 'Terminated', tone: 'neutral', live: false };
  });

  // Tooltips and aria-keyshortcuts follow the keymap preset (one shared table).
  const preset = $derived(ideKeymapPresetOf(idePreferences.current.keymapPreset));
  function tip(id: IdeShortcutId, title: string): string {
    return compact ? title : withKeyHint(title, ideShortcutChords(id, preset).map(ideChordLabel));
  }
  function keys(id: IdeShortcutId): string | undefined {
    const chords = ideShortcutChords(id, preset);
    return chords.length > 0 ? chords.map(chordAria).join(' ') : undefined;
  }

  onMount(() => {
    const ctl = new AbortController();
    void ide.debugHub.followLive(ctl.signal);
    const unsubWatch = subscribeWatchMeta(() => { watchMetaRev += 1; });
    return () => { ctl.abort(); unsubWatch(); };
  });

  const pauses = createPauseHistory(() => lastSeq);
  const { inspectMatchingSourceRevision, acknowledgeStaleSource } = pauses;
  const recordedStops = $derived(pauses.recordedStops);
  const capturedExceptions = $derived(pauses.capturedExceptions);
  const unityReloadReport = $derived(pauses.unityReloadReport);
  const staleSourceReport = $derived(pauses.staleSourceReport);

  const adapterBreakpointResponses = $derived.by((): AdapterBreakpointResponse[] => {
    if (!dbg) return [];
    const adapterName = dbg.adapter || 'Debug adapter';
    const src = dbg.breakpoints.length > 0 ? dbg.breakpoints : ide.allBreakpoints;
    return src.map((bp) => ({
      path: bp.path,
      requestedLine: bp.line,
      boundLine: bp.verified ? bp.line : null,
      verified: bp.verified !== false,
      adapterMessage: bp.message ?? null,
      adapterName,
    }));
  });

  const lockReports = $derived(
    dbg ? extractThreadLockReports(dbg.threads, dbg.output) : [],
  );

  const watchItemsForDiagnostics = $derived.by(() => {
    void watchMetaRev;
    return toWatchExpressionItems(ide.watches);
  });

  const dbWatchTx = $derived(
    deriveDbWatchTxContext(ideDbWatch.watch, dbg, ide.expandedVariables),
  );

  const logStopLinks = $derived.by((): LogStopLink[] => {
    if (recordedStops.length === 0 || consoleLines.length === 0) return [];
    const links: LogStopLink[] = [];
    const recent = consoleLines.slice(-60);
    for (let i = 0; i < recent.length; i++) {
      const line = recent[i];
      const seq = line.seq ?? i + 1;
      const link = linkLogLineToStop({ seq, text: line.text, configId: dbg?.config_id ?? dbg?.id ?? null }, recordedStops);
      if (link && link.matchBasis === 'file_line_and_sequence') links.push(link);
    }
    return links.slice(-10);
  });

  const projectRootPaths = $derived(ide.projectRoots.map((r) => r.path));

  const hasDiagnosticsContent = $derived(
    Boolean(
      staleSourceReport ||
        unityReloadReport ||
        lockReports.length > 0 ||
        capturedExceptions.length > 0 ||
        adapterBreakpointResponses.some((b) => !b.verified) ||
        logStopLinks.length > 0 ||
        (dbWatchTx && annotateDbWatchVisibility(dbWatchTx).warning) ||
        varDiffState.previousStopSeq > 0,
    ),
  );

  function handleJumpToStop(_stopSeq: number, file: string | null, line: number | null): void {
    if (file) void ide.openFile(file, { line: line ?? 1, preview: false });
  }

  $effect(() => {
    if (!dbg || dbg.state === 'terminated' || dbg.state === 'error' || ide.debugStreamActive) return;
    const sessionId = dbg.id;
    const poller = pollWhileVisible(
      async (signal) => {
        const cur = untrack(() => ide.activeDebug);
        if (!cur || cur.id !== sessionId || cur.state === 'terminated' || cur.state === 'error') return;
        try {
          const res = await api.bg.get<{ session: IdeDebugSessionSnapshot }>(
            `/ide/debug/sessions/${encodeURIComponent(sessionId)}`,
            signal,
          );
          const next = res.session;
          if (!next) return;
          const nOut = next.output ?? [];
          const cOut = cur.output ?? [];
          const changed =
            next.revision !== cur.revision ||
            next.state !== cur.state ||
            next.active_frame_id !== cur.active_frame_id ||
            next.paused_file !== cur.paused_file ||
            next.paused_line !== cur.paused_line ||
            (next.stack_frames?.length ?? 0) !== (cur.stack_frames?.length ?? 0) ||
            (next.scopes?.length ?? 0) !== (cur.scopes?.length ?? 0) ||
            nOut.length !== cOut.length ||
            // At the output cap the length stays put: compare the tail too.
            lastOutputSeq(nOut) !== lastOutputSeq(cOut) ||
            nOut[nOut.length - 1]?.text !== cOut[cOut.length - 1]?.text;
          if (changed) ide.applyDebugSnapshot(next);
        } catch { /* transient or ended */ }
      },
      { ms: 900, floorMs: 500, immediate: false },
    );
    const stopPauseSync = syncPollerWithPageActive(poller, isPageActive);
    return () => { stopPauseSync(); poller.stop(); };
  });

  async function onEvalSubmit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const expr = replInput.trim();
    if (!expr || !dbg || evaluating) return;
    evaluating = true;
    replHistory = [expr, ...replHistory.filter((h) => h !== expr)].slice(0, 50);
    historyIdx = -1;
    replInput = '';
    const at = lastSeq;
    const before = new Set(ide.replEntries.map((r) => r.id));
    try { await ide.evaluateDebug(expr, 'repl', dbg.active_frame_id ?? undefined); }
    finally {
      evaluating = false;
      const added = ide.replEntries.filter((r) => !before.has(r.id) && typeof r.afterSeq !== 'number');
      if (added.length > 0) replAt = { ...replAt, ...Object.fromEntries(added.map((r) => [r.id, at])) };
    }
  }

  function onReplKeydown(e: KeyboardEvent): void {
    if (e.key === 'ArrowUp' && replHistory.length > 0) {
      e.preventDefault();
      historyIdx = Math.min(replHistory.length - 1, historyIdx + 1);
      replInput = replHistory[historyIdx] ?? '';
    } else if (e.key === 'ArrowDown' && historyIdx >= 0) {
      e.preventDefault();
      historyIdx -= 1;
      replInput = historyIdx >= 0 ? (replHistory[historyIdx] ?? '') : '';
    }
  }

  function setExceptions(next: boolean): void {
    ide.breakOnExceptions = next;
    void ide.syncBreakpointsToSession();
  }

  function showConsole(): void {
    if (ideDockPrefs.debuggerLayout === 'tabbed') activeSubTab = 'console';
    else if (!ideDockPrefs.dbgShowConsole) ideDockPrefs.toggleConsolePane();
  }

  function dismissError(): void {
    ideDebugLaunch.startError = null;
    if (dbg?.error) dismissedErrorFor = dbg.id;
  }

  function retryLaunch(): void {
    dismissError();
    void ide.startDebug();
  }

  function openMore(e: MouseEvent): void {
    const tabbed = ideDockPrefs.debuggerLayout === 'tabbed';
    const items: MenuItem[] = [
      { label: 'Tabbed layout', checked: tabbed, action: () => { if (!tabbed) ideDockPrefs.toggleDebuggerLayout(); } },
      { label: 'Split columns', checked: !tabbed, action: () => { if (tabbed) ideDockPrefs.toggleDebuggerLayout(); } },
      { separator: true },
      ...(tabbed
        ? [
            { label: 'Debugger view', checked: activeSubTab === 'debugger', action: () => (activeSubTab = 'debugger') },
            { label: 'Console view', checked: activeSubTab === 'console', action: () => (activeSubTab = 'console') },
            { label: 'Frames column', checked: ideDockPrefs.dbgShowFrames, action: () => ideDockPrefs.toggleFrames() },
          ]
        : [
            { label: 'Frames column', checked: ideDockPrefs.dbgShowFrames, action: () => ideDockPrefs.toggleFrames() },
            { label: 'Variables column', checked: ideDockPrefs.dbgShowVariables, action: () => ideDockPrefs.toggleVariables() },
            { label: 'Console column', checked: ideDockPrefs.dbgShowConsole, action: () => ideDockPrefs.toggleConsolePane() },
          ]),
      ...(liveCount > 1 ? [{ label: `Stop all debug sessions (${liveCount})`, icon: 'stop' as const, action: () => void ide.debugHub.stopAll() }] : []),
      ...(dbg && isEndedDebug(dbg) && ide.debugSessions.length > 1 ? [{ label: 'Close this session', icon: 'x' as const, action: () => ide.debugHub.close(dbg.id) }] : []),
      { separator: true },
      { label: 'Mute breakpoints', checked: areIdeBreakpointsMuted(), action: () => toggleIdeBreakpointsMuted() },
      { label: 'Break on exceptions', checked: ide.breakOnExceptions, action: () => setExceptions(!ide.breakOnExceptions) },
      { label: `Breakpoints (${ide.allBreakpoints.length})…`, icon: 'dot', action: () => void openBreakpointsList() },
      ...(dbg?.supports_read_memory || dbg?.supports_disassemble ? [{ separator: true as const }] : []),
      ...(dbg?.supports_read_memory ? [{ label: 'Memory view', icon: 'layers' as const, checked: lowLevel.view === 'memory', action: () => lowLevel.show('memory') }] : []),
      ...(dbg?.supports_disassemble ? [{ label: 'Disassembly view', icon: 'code' as const, checked: lowLevel.view === 'disassembly', action: () => lowLevel.show('disassembly') }] : []),
      ...(dbg?.supports_hot_swap
        ? [
            { separator: true as const },
            {
              label: 'Apply code changes',
              icon: 'zap' as const,
              disabled: !hotSwapReady || swapping,
              title: hotSwapReady ? 'Build and reload changed method bodies into the running program' : 'The program is not running',
              action: () => void import('./debug/ideHotSwap').then((m) => m.applyCodeChanges(ide)),
            },
          ]
        : []),
      ...(hasSteps
        ? [
            { separator: true },
            {
              label: 'Skip to next step',
              disabled: !canSkipStep,
              title: canSkipStep ? undefined : 'No step is left to run',
              action: () => void ide.debugCommand('skip_step'),
            },
          ]
        : []),
      { separator: true },
      {
        label: 'Ask Agent about this stop',
        icon: 'assistant',
        disabled: !isPaused || !dbg,
        title: isPaused ? undefined : 'Pause at a breakpoint to ask the agent',
        action: () => dbg && ideAgent.attachDebugFrame(dbg, ide.expandedVariables, { openPanel: true }),
      },
    ];
    ctxMenu.show(e, items);
  }
</script>

{#snippet evalBar(showLatestPreview: boolean)}
  {#if showLatestPreview && latestRepl}
    <div class="dbg-quick-repl">
      <span class="dbg-repl-expr mono">&gt; {latestRepl.expression}:</span>
      <span class="dbg-repl-val mono ellipsis" class:is-err={latestRepl.isError} title={latestRepl.result}>{latestRepl.result}</span>
      <button type="button" class="dbg-pane-btn" onclick={showConsole} title="Open full Console output">
        Console ({consoleCount})
      </button>
    </div>
  {/if}
  <form class="dbg-repl-form" onsubmit={(e) => void onEvalSubmit(e)}>
    <input
      class="input dbg-inline-input mono"
      type="text"
      dir="ltr"
      aria-label="Evaluate expression"
      placeholder={isPaused ? 'Evaluate expression (↑/↓ history)…' : 'Pause to evaluate…'}
      bind:value={replInput}
      onkeydown={onReplKeydown}
      disabled={!isLive}
    />
    <button
      type="button"
      class="btn small ghost"
      disabled={!replInput.trim()}
      title="Add expression to Watches"
      onclick={() => {
        const expr = replInput.trim();
        if (!expr) return;
        ide.addWatch(expr);
        replInput = '';
      }}
      data-testid="ide-debug-repl-watch"
    >
      <Icon name="eye" size={12} /><span>Watch</span>
    </button>
    <button type="submit" class="btn small" disabled={!isLive || !replInput.trim() || evaluating}>
      {evaluating ? 'Evaluating…' : 'Evaluate'}
    </button>
  </form>
{/snippet}

<div class="dbg-root" class:is-compact={compact} data-testid="ide-debugger-panel">
  <header class="dbg-bar" data-testid="ide-debug-bar">
    <div class="dbg-controls" role="toolbar" aria-label="Debugger execution controls">
      {#if isRunning}
        <button type="button" class="icon-btn" aria-label="Pause program" title="Pause program" disabled={swapping} onclick={() => void ide.pauseDebug()} data-testid="ide-debug-pause"><Icon name="pause" size={13} /></button>
      {:else}
        <button type="button" class="icon-btn" aria-label={tip('resume', 'Resume program')} title={tip('resume', 'Resume program')} aria-keyshortcuts={keys('resume')} disabled={!isPaused} onclick={() => void ide.resumeDebug()} data-testid="ide-debug-resume"><Icon name="play" size={13} /></button>
      {/if}
      <span class="dbg-sep" aria-hidden="true"></span>
      <button type="button" class="icon-btn" aria-label={tip('stepOver', 'Step over')} title={tip('stepOver', 'Step over')} aria-keyshortcuts={keys('stepOver')} disabled={!isPaused} onclick={() => void ide.stepOver()} data-testid="ide-debug-step-over"><Icon name="stepOver" size={13} /></button>
      <button type="button" class="icon-btn" aria-label={tip('stepInto', 'Step into')} title={tip('stepInto', 'Step into')} aria-keyshortcuts={keys('stepInto')} disabled={!isPaused} onclick={() => void ide.stepInto()} data-testid="ide-debug-step-into"><Icon name="stepInto" size={13} /></button>
      <button type="button" class="icon-btn" aria-label={tip('stepOut', 'Step out')} title={tip('stepOut', 'Step out')} aria-keyshortcuts={keys('stepOut')} disabled={!isPaused} onclick={() => void ide.stepOut()} data-testid="ide-debug-step-out"><Icon name="stepOut" size={13} /></button>
      <button type="button" class="icon-btn" aria-label={tip('runToCursor', 'Run to cursor')} title={tip('runToCursor', 'Run to cursor')} aria-keyshortcuts={keys('runToCursor')} disabled={!isPaused || !ide.activePath} onclick={() => void ide.runToCursor()}><Icon name="target" size={13} /></button>
      <span class="dbg-sep" aria-hidden="true"></span>
      <!-- A guest can't restart the host's session (it relaunches the host's program, as the host). -->
      <button type="button" class="icon-btn" aria-label={tip('restartDebug', 'Restart debug session')} title={ide.collabIsGuest ? 'Only the host can restart the debug session' : tip('restartDebug', 'Restart debug session')} aria-keyshortcuts={keys('restartDebug')} disabled={ide.collabIsGuest || (!isLive && !ide.canRestartDebug) || ide.debugLoading} onclick={() => void ide.restartDebug()} data-testid="ide-debug-restart"><Icon name="refresh" size={13} /></button>
      <button type="button" class="icon-btn dbg-stop" class:is-live={isLive} aria-label={tip('stop', 'Stop debug session')} title={tip('stop', 'Stop debug session')} aria-keyshortcuts={keys('stop')} disabled={!isLive} onclick={() => void ide.stopDebug()} data-testid="ide-debug-stop"><Icon name="stop" size={13} /></button>
    </div>

    <span class="dbg-host-only" role="status" data-testid="ide-debug-host-only">{ide.collabIsGuest ? (ideCollabNotices.debug ?? '') : ''}</span>

    {#if dbg}
      <div class="dbg-meta">
        <Badge tone={statusBadge.tone} label={statusBadge.label} dot live={statusBadge.live} status={dbg.state} title={`${statusBadge.label} — ${dbg.language} · ${dbg.adapter}`} testid="ide-debug-status" />
        {#if dbg.paused_file && dbg.paused_line}
          <button
            type="button"
            class="btn small ghost mono dbg-compact-btn dbg-loc"
            dir="ltr"
            title={`Jump to paused line ${dbg.paused_file}:${dbg.paused_line}`}
            onclick={() => dbg.paused_file && dbg.paused_line && void ide.openFile(dbg.paused_file, { line: dbg.paused_line, preview: false })}
            data-testid="ide-debug-location"
          >{ideBasename(dbg.paused_file)}:{dbg.paused_line}</button>
        {/if}
      </div>
    {/if}

    {#if areIdeBreakpointsMuted()}
      <button
        type="button"
        class="dbg-warn-pill"
        title="Breakpoints are muted — click to unmute"
        onclick={() => toggleIdeBreakpointsMuted()}
        data-testid="ide-debug-muted-pill"
      >
        <Icon name="warning" size={12} />
        <span>Breakpoints muted</span>
      </button>
    {/if}
    {#if ide.breakOnExceptions}
      <button
        type="button"
        class="dbg-exc-pill"
        title="Breaking on exceptions — click to disable"
        onclick={() => setExceptions(false)}
        data-testid="ide-debug-exceptions-pill"
      >
        <Icon name="zap" size={12} />
        <span>Exceptions</span>
      </button>
    {/if}

    <span class="grow"></span>

    {#if dbg}
      <button
        type="button"
        class="dbg-pane-btn"
        class:is-on={diagnosticsOpen}
        aria-pressed={diagnosticsOpen}
        title="Show debugger diagnostics (locks, exceptions, variable diff, log-stop links, Unity reloads)"
        onclick={() => (diagnosticsOpen = !diagnosticsOpen)}
        data-testid="ide-debug-diagnostics-toggle"
      >Diagnostics{#if hasDiagnosticsContent} •{/if}</button>
    {/if}

    {#if dbg && ideDockPrefs.debuggerLayout === 'tabbed'}
      <div class="segmented dbg-subtabs" role="group" aria-label="Debugger sub-views">
        <button type="button" class:active={activeSubTab === 'debugger'} aria-pressed={activeSubTab === 'debugger'} onclick={() => (activeSubTab = 'debugger')} data-testid="ide-debug-subtab-debugger">Debugger</button>
        <button type="button" class:active={activeSubTab === 'console'} aria-pressed={activeSubTab === 'console'} onclick={() => (activeSubTab = 'console')} data-testid="ide-debug-subtab-console">Console{consoleCount > 0 ? ` (${consoleCount})` : ''}</button>
      </div>
    {/if}
    <button type="button" class="icon-btn dbg-more" aria-label="More debugger options" title="More debugger options" aria-haspopup="menu" onclick={openMore} data-testid="ide-debug-more">
      <Icon name="more" size={13} />
    </button>
  </header>

  {#if ide.debugSessions.length > 1}<IdeDebugSessionSwitcher />{/if}
  {#if dbg && stepsView}
    {#await stepsView then m}
      <m.default {dbg} onshowconsole={showConsole} />
    {/await}
  {/if}
  {#if dbg && (ideDbWatch.watch || ideDbWatch.prodWaiting)}<IdeDbWatchStrip />{/if}

  <div role="alert">
  {#if dbg && staleSourceReport}
    {@const matchRev = staleSourceReport.rebuild_prompt?.matching_revision ?? null}
    <div class="dbg-stale-banner" data-testid="ide-debug-stale-source-banner">
      <Icon name="warning" size={13} />
      <span class="dbg-stale-msg">{staleSourceReport.rebuild_prompt?.message ?? `Stale source detected: ${staleSourceReport.stale_files.join(', ')}`}</span>
      {#if matchRev && staleSourceReport.stale_files[0]}
        <button type="button" class="btn small ghost" onclick={() => void inspectMatchingSourceRevision(staleSourceReport!.stale_files[0], matchRev)}>Inspect {matchRev.slice(0, 8)}</button>
      {/if}
      <button type="button" class="btn small" onclick={() => void acknowledgeStaleSource()} data-testid="ide-debug-ack-stale-source">Step anyway</button>
    </div>
  {/if}

  </div>
  {#if dbg && (diagnosticsOpen || Boolean(unityReloadReport) || lockReports.length > 0 || capturedExceptions.length > 0)}
    <div class="dbg-diag-wrap">
      <IdeDebugDiagnosticsStrip
        breakpointResponses={adapterBreakpointResponses}
        exceptions={capturedExceptions}
        projectRoots={projectRootPaths}
        watches={watchItemsForDiagnostics}
        autoStepping={dbg.stopped_reason === 'step'}
        currentStopSeq={dbg.stop_seq ?? 0}
        currentFrameId={dbg.active_frame_id ?? null}
        previousStopSeq={varDiffState.previousStopSeq}
        previousVariables={varDiffState.previousVariables}
        currentVariables={varDiffState.currentVariables}
        {lockReports}
        {logStopLinks}
        {dbWatchTx}
        {unityReloadReport}
        onselectthread={(tid) => void selectDebugThread(tid)}
        onjumptostop={handleJumpToStop}
        ontogglewatchretain={(wid, retain) => {
          const w = ide.watches.find((x) => x.id === wid);
          if (w) setWatchRetain(wid, w.expression, retain);
        }}
        onopenframe={(p, line) => void ide.openFile(p, { line, preview: false })}
      />
    </div>
  {/if}

  {#if errorCard}
    <IdeDebugErrorCard card={errorCard} onshowoutput={showConsole} ondismiss={dismissError} onretry={retryLaunch} />
  {/if}
  <IdeAgentStoppedDriving />

  {#if !dbg}
    {#if !errorCard}
      <div class="dbg-empty-wrap">
        <LoadState what="debug session" loading={ide.debugLoading} empty={true} variant="panel" rows={3}>
          {#snippet emptyView()}
            <EmptyState
              icon="bug"
              title="No active debug session"
              body="Set a breakpoint in the gutter and click Debug, or click the bug icon next to any test."
              actionLabel={ide.hasTarget ? 'Start debugging' : undefined}
              actionIcon="bug"
              actionKind="secondary"
              onaction={ide.hasTarget ? () => void ide.startDebug() : undefined}
              headingLevel={2}
            />
          {/snippet}
        </LoadState>
      </div>
    {/if}
  {:else if lowLevelView}
    {#await lowLevelView then m}<m.default {dbg} />{/await}
  {:else if ideDockPrefs.debuggerLayout === 'tabbed'}
    {#if activeSubTab === 'console'}
      <div class="dbg-full-console" data-testid="ide-debug-console-full">
        <IdeConsoleView
          sessionKey={dbg.id}
          lines={consoleLines}
          {replEntries}
          cwd={dbg.launch?.cwd ?? null}
          stopMarkers={recordedStops}
          configId={dbg.config_id ?? dbg.id}
          onjumptostop={handleJumpToStop}
          emptyText="Program output and evaluated expressions appear here."
          clearLabel="Clear debug console and evaluate history"
          onclear={() => ide.clearRepl()}
        >
          {#snippet footer()}{@render evalBar(false)}{/snippet}
        </IdeConsoleView>
      </div>
    {:else}
      <div class="dbg-flex">
        <IdeDebuggerInspector
          {dbg}
          bind:phoneOpen={framesPushed}
          showFrames={ideDockPrefs.dbgShowFrames}
          showVariables={true}
          hasTrailingConsole={false}
          onvardiffchange={(payload) => (varDiffState = payload)}
        >
          {#snippet quickEvalSlot()}{@render evalBar(true)}{/snippet}
        </IdeDebuggerInspector>
      </div>
    {/if}
  {:else}
    <div class="dbg-flex" data-testid="ide-debug-split-grid">
      <IdeDebuggerInspector
        {dbg}
        bind:phoneOpen={framesPushed}
        showFrames={ideDockPrefs.dbgShowFrames}
        showVariables={ideDockPrefs.dbgShowVariables}
        hasTrailingConsole={ideDockPrefs.dbgShowConsole}
        onvardiffchange={(payload) => (varDiffState = payload)}
      >
        {#snippet quickEvalSlot()}
          {#if !ideDockPrefs.dbgShowConsole}{@render evalBar(true)}{/if}
        {/snippet}
      </IdeDebuggerInspector>

      {#if ideDockPrefs.dbgShowConsole}
        <section class="dbg-console-col" aria-label="Debug console and evaluate" hidden={consoleHidden} data-testid="ide-debug-console-pane">
          <IdeConsoleView
            sessionKey={dbg.id}
            lines={consoleLines}
            {replEntries}
            cwd={dbg.launch?.cwd ?? null}
            stopMarkers={recordedStops}
            configId={dbg.config_id ?? dbg.id}
            onjumptostop={handleJumpToStop}
            title="Console"
            emptyText="Program output and evaluated expressions appear here."
            clearLabel="Clear debug console and evaluate history"
            onclear={() => ide.clearRepl()}
          >
            {#snippet footer()}{@render evalBar(false)}{/snippet}
          </IdeConsoleView>
        </section>
      {/if}
    </div>
  {/if}
</div>

<style>
  .dbg-host-only { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-inline-size: 0; flex-shrink: 1; }
  .dbg-host-only:empty { display: none; }
  .dbg-root { container-type: inline-size; display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; min-inline-size: 0; background: var(--surface); }
  /* One row that never scrolls sideways: the controls never shrink, the
     status/location give way first (ellipsis, then hidden). */
  .dbg-bar {
    display: flex; align-items: center; gap: 6px;
    block-size: 32px; min-block-size: 32px; max-block-size: 32px;
    padding-inline: 8px; border-block-end: 1px solid var(--border);
    background: var(--surface); flex-shrink: 0; overflow: hidden;
  }
  .dbg-controls { display: flex; align-items: center; gap: 2px; flex-shrink: 0; }
  .dbg-meta { display: flex; align-items: center; gap: 4px; min-inline-size: 0; flex: 0 1 auto; overflow: hidden; }
  .dbg-meta :global(.badge) { min-inline-size: 0; }
  .dbg-loc { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; flex: 0 1 auto; }
  .dbg-compact-btn { block-size: 22px; padding-block: 0; }
  .dbg-subtabs { block-size: 22px; flex-shrink: 0; }
  .dbg-subtabs button { block-size: auto; padding-block: 0; padding-inline: 8px; font-size: var(--fs-xs); white-space: nowrap; flex-shrink: 0; }
  .dbg-more { flex-shrink: 0; }
  .dbg-stop.is-live { color: var(--danger); }
  .dbg-pane-btn {
    display: inline-flex; align-items: center; gap: 4px; block-size: 22px; padding-inline: 6px;
    border: 1px solid var(--border); border-radius: var(--radius-s);
    background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); white-space: nowrap; cursor: pointer;
  }
  .dbg-pane-btn:hover { background: var(--hover); color: var(--text); }
  .dbg-pane-btn.is-on { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); }
  .dbg-diag-wrap { padding: 6px 8px; border-block-end: 1px solid var(--border); background: var(--surface); max-block-size: 36%; overflow-y: auto; flex-shrink: 0; }
  .dbg-stale-banner {
    display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 6px 10px;
    border-block-end: 1px solid var(--warning); background: var(--warning-soft); color: var(--text); font-size: var(--fs-xs); flex-shrink: 0;
  }
  .dbg-stale-msg { flex: 1; min-inline-size: 0; }
  .dbg-warn-pill {
    display: inline-flex; align-items: center; gap: 4px; block-size: 22px; padding-inline: 8px;
    border: 1px solid var(--warning); border-radius: var(--radius-s);
    background: var(--warning-soft); color: var(--warning); font-size: var(--fs-xs); font-weight: 600;
    white-space: nowrap; cursor: pointer; flex-shrink: 0;
  }
  .dbg-warn-pill:hover { filter: brightness(1.06); }
  .dbg-exc-pill {
    display: inline-flex; align-items: center; gap: 4px; block-size: 22px; padding-inline: 8px;
    border: 1px solid var(--accent-line); border-radius: var(--radius-s);
    background: var(--accent-soft); color: var(--accent-text); font-size: var(--fs-xs); font-weight: 500;
    white-space: nowrap; cursor: pointer; flex-shrink: 0;
  }
  .dbg-exc-pill:hover { background: var(--hover); }
  .dbg-sep { inline-size: 1px; block-size: 14px; background: var(--border); margin-inline: 2px; flex-shrink: 0; }
  .dbg-empty-wrap { flex: 1; min-block-size: 0; overflow-y: auto; display: flex; align-items: center; justify-content: center; }
  .dbg-console-col[hidden] { display: none; }
  .dbg-full-console, .dbg-console-col { flex: 1; min-block-size: 0; min-inline-size: 0; display: flex; flex-direction: column; }
  .dbg-flex { flex: 1; min-block-size: 0; min-inline-size: 0; display: flex; overflow: hidden; }
  .dbg-quick-repl { display: flex; align-items: center; gap: 6px; padding: 4px 8px; border-block-start: 1px solid var(--separator); background: var(--surface-2); font-size: var(--fs-xs); }
  .dbg-repl-expr { color: var(--text-dim); flex-shrink: 0; }
  .dbg-repl-val { flex: 1; min-inline-size: 0; color: var(--text); }
  .dbg-repl-val.is-err { color: var(--danger); }
  .dbg-repl-form { display: flex; align-items: center; gap: 6px; padding: 4px 8px; border-block-start: 1px solid var(--border); background: var(--surface); flex-shrink: 0; }
  .dbg-inline-input { flex: 1; min-inline-size: 0; block-size: 24px; font-size: var(--fs-xs); }
  @container (max-width: 560px) { .dbg-loc { display: none; } }
  @container (max-width: 460px) { .dbg-subtabs, .dbg-meta { display: none; } }
  /* Stacked (phone) layout, decided by the IDE's own layout flag: 44 px tap
     targets; the row wraps (status + view switch under the controls) rather
     than scrolling sideways. */
  .dbg-root.is-compact .dbg-bar { block-size: auto; max-block-size: none; flex-wrap: wrap; padding-block: 4px; row-gap: 4px; }
  .dbg-root.is-compact .dbg-controls :global(.icon-btn), .dbg-root.is-compact .dbg-more { min-inline-size: 44px; min-block-size: 44px; }
  .dbg-root.is-compact .dbg-subtabs { block-size: 36px; }
  .dbg-root.is-compact .dbg-meta { display: flex; }
  .dbg-root.is-compact .dbg-subtabs { display: inline-flex; }
  .dbg-root.is-compact .dbg-flex { flex-direction: column; overflow-y: auto; }
</style>
