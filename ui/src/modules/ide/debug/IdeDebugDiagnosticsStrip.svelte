<script lang="ts">
  // Focused Debugger Diagnostics Strip (OT-17.08..OT-17.16, OT-17.26):
  // - Skipped breakpoint explanations from adapter responses
  // - Exceptions grouped by first project-owned frame
  // - Watch retention toggle, auto-step deferral, and previous-pause badges
  // - Consecutive-stop variable diff summary
  // - Blocked lock owner thread highlight (with deadlock cycle indicator)
  // - Log-to-stop correlation jump
  // - DB Watch transaction visibility badge
  // - Unity domain-reload breakpoint intent preservation + failed bindings
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import {
    annotateDbWatchVisibility,
    compareStopVariables,
    evaluateWatchPauseFreshness,
    explainSkippedBreakpoints,
    groupExceptionsByProjectFrame,
    highlightBlockedLockOwners,
    planWatchEvaluationForStep,
    type AdapterBreakpointResponse,
    type CapturedExceptionEvent,
    type DbWatchTxContext,
    type LogStopLink,
    type ThreadLockReport,
    type UnityDomainReloadReport,
    type VariableSnapshotEntry,
    type WatchExpressionItem,
  } from '../ideRunDebugSession';

  interface Props {
    breakpointResponses?: readonly AdapterBreakpointResponse[];
    exceptions?: readonly CapturedExceptionEvent[];
    projectRoots?: readonly string[];
    watches?: readonly WatchExpressionItem[];
    autoStepping?: boolean;
    currentStopSeq?: number;
    currentFrameId?: number | null;
    previousStopSeq?: number;
    previousVariables?: Readonly<Record<string, VariableSnapshotEntry>>;
    currentVariables?: Readonly<Record<string, VariableSnapshotEntry>>;
    lockReports?: readonly ThreadLockReport[];
    logStopLinks?: readonly LogStopLink[];
    dbWatchTx?: DbWatchTxContext | null;
    unityReloadReport?: UnityDomainReloadReport | null;
    onselectthread?: (threadId: number) => void;
    onjumptostop?: (stopSeq: number, file: string | null, line: number | null) => void;
    ontogglewatchretain?: (watchId: string, retain: boolean) => void;
    onopenframe?: (path: string, line: number) => void;
  }

  let {
    breakpointResponses = [],
    exceptions = [],
    projectRoots = [],
    watches = [],
    autoStepping = false,
    currentStopSeq = 1,
    currentFrameId = null,
    previousStopSeq = 0,
    previousVariables = {},
    currentVariables = {},
    lockReports = [],
    logStopLinks = [],
    dbWatchTx = null,
    unityReloadReport = null,
    onselectthread,
    onjumptostop,
    ontogglewatchretain,
    onopenframe,
  }: Props = $props();

  const skippedBps = $derived(
    explainSkippedBreakpoints(breakpointResponses).filter((b) => b.category !== 'bound'),
  );
  const exceptionGroups = $derived(groupExceptionsByProjectFrame(exceptions, projectRoots));
  const watchPlans = $derived(planWatchEvaluationForStep(watches, { autoStepping }));
  const watchFreshness = $derived(
    evaluateWatchPauseFreshness(watches, currentStopSeq, currentFrameId),
  );
  const varDiff = $derived(
    previousStopSeq > 0
      ? compareStopVariables(previousStopSeq, previousVariables, currentStopSeq, currentVariables)
      : null,
  );
  const lockHighlights = $derived(highlightBlockedLockOwners(lockReports));
  const dbVisibility = $derived(dbWatchTx ? annotateDbWatchVisibility(dbWatchTx) : null);
</script>

<section class="dds-root" aria-label="Debugger diagnostics" data-testid="ide-debug-diagnostics-strip">
  {#if dbVisibility}
    <div class="dds-card" class:dds-warn={Boolean(dbVisibility.warning)} data-testid="ide-db-watch-tx-visibility">
      <div class="dds-head">
        <Icon name="db" size={14} />
        <span class="dds-title">DB Watch transaction visibility</span>
        <Badge tone={dbVisibility.warning ? 'warn' : 'ok'} label={dbVisibility.badgeLabel} />
      </div>
      <p class="dds-copy">{dbVisibility.warning ?? dbVisibility.detail}</p>
    </div>
  {/if}

  {#if lockHighlights.length > 0}
    <div class="dds-card dds-warn" data-testid="ide-lock-owner-highlight">
      <div class="dds-head">
        <Icon name="zap" size={14} />
        <span class="dds-title">Blocked lock ownership</span>
      </div>
      <div class="dds-list">
        {#each lockHighlights as lock (lock.lockId)}
          <div class="dds-row">
            <span class="dds-copy">{lock.summary}</span>
            <Badge
              tone={lock.partOfDeadlockCycle ? 'bad' : 'warn'}
              label={lock.partOfDeadlockCycle ? 'Deadlock cycle' : `Owner #${lock.ownerThreadId}`}
            />
            {#if onselectthread}
              <button
                type="button"
                class="btn small ghost"
                onclick={() => onselectthread(lock.ownerThreadId)}
              >
                Inspect owner
              </button>
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if unityReloadReport}
    <div class="dds-card" class:dds-warn={unityReloadReport.failedBindings.length > 0} data-testid="ide-unity-reload-report">
      <div class="dds-head">
        <Icon name="refresh" size={14} />
        <span class="dds-title">Unity domain reload #{unityReloadReport.reloadSeq}</span>
        <Badge tone="info" variant="outline" label={`${unityReloadReport.reboundCount} rebound`} />
        {#if unityReloadReport.failedBindings.length > 0}
          <Badge tone="bad" label={`${unityReloadReport.failedBindings.length} unbound`} />
        {/if}
      </div>
      <p class="dds-copy">{unityReloadReport.summary}</p>
      {#if unityReloadReport.failedBindings.length > 0}
        <div class="dds-list">
          {#each unityReloadReport.failedBindings as fb (`${fb.path}:${fb.requestedLine}`)}
            <div class="dds-row">
              <span class="mono dds-loc" dir="ltr">{fb.path}:{fb.requestedLine}</span>
              <span class="dds-dim">{fb.reason}</span>
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}

  {#if skippedBps.length > 0}
    <div class="dds-card" data-testid="ide-skipped-breakpoints">
      <div class="dds-head">
        <Icon name="bug" size={14} />
        <span class="dds-title">Skipped or shifted breakpoints</span>
        <Badge tone="warn" variant="outline" label={plural(skippedBps.length, 'breakpoint')} />
      </div>
      <div class="dds-list">
        {#each skippedBps as bp (`${bp.path}:${bp.requestedLine}`)}
          <div class="dds-row">
            <span class="mono dds-loc" dir="ltr">{bp.path}:{bp.requestedLine}</span>
            <span class="dds-copy">{bp.headline} — {bp.nextStep}</span>
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if exceptionGroups.length > 0}
    <div class="dds-card" data-testid="ide-exception-groups">
      <div class="dds-head">
        <Icon name="frame" size={14} />
        <span class="dds-title">Exceptions by first project frame</span>
      </div>
      <div class="dds-list">
        {#each exceptionGroups as g (g.groupKey)}
          <div class="dds-row">
            <span class="mono dds-loc" dir="ltr">
              {#if g.firstProjectFrame}
                {g.firstProjectFrame.path}:{g.firstProjectFrame.line} ({g.firstProjectFrame.name})
              {:else}
                External ({g.exceptionTypes.join(', ')})
              {/if}
            </span>
            <span class="dds-dim">{g.latestMessage}</span>
            <Badge tone="bad" variant="outline" label={plural(g.count, 'hit')} />
            {#if g.firstProjectFrame?.path && onopenframe}
              <button
                type="button"
                class="btn small ghost"
                onclick={() => onopenframe(g.firstProjectFrame!.path!, g.firstProjectFrame!.line)}
              >
                Open frame
              </button>
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if watches.length > 0}
    <div class="dds-card" data-testid="ide-watch-diagnostics">
      <div class="dds-head">
        <Icon name="eye" size={14} />
        <span class="dds-title">Watches — pause #{currentStopSeq}</span>
        {#if autoStepping}
          <Badge tone="info" label="Auto-step budget active" />
        {/if}
      </div>
      <div class="dds-list">
        {#each watches as w, i (w.id)}
          {@const plan = watchPlans[i]}
          {@const fresh = watchFreshness[i]}
          <div class="dds-row">
            <label class="dds-check">
              <input
                type="checkbox"
                checked={w.selectedToRetain}
                aria-label={`Retain watch ${w.expression} across restarts`}
                onchange={(e) => ontogglewatchretain?.(w.id, (e.currentTarget as HTMLInputElement).checked)}
              />
              <span class="mono dds-loc" dir="ltr">{w.expression}</span>
            </label>
            <span class="mono dds-val" dir="ltr">{w.lastValue ?? '—'}</span>
            <div class="dds-badges">
              {#if plan?.action === 'defer_during_auto_step'}
                <Badge tone="warn" variant="outline" label="Deferred (auto-step)" title={plan.reason} />
              {/if}
              {#if fresh?.badgeLabel}
                <Badge tone="info" variant="outline" label={fresh.badgeLabel} title={fresh.tooltip} />
              {/if}
            </div>
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if varDiff && (varDiff.changed.length > 0 || varDiff.added.length > 0 || varDiff.removed.length > 0)}
    <div class="dds-card" data-testid="ide-stop-var-diff">
      <div class="dds-head">
        <Icon name="swap" size={14} />
        <span class="dds-title">Variables changed (stop #{varDiff.previousStopSeq} → #{varDiff.currentStopSeq})</span>
        <Badge tone="info" variant="outline" label={plural(varDiff.changed.length, 'change')} />
      </div>
      <div class="dds-list">
        {#each varDiff.changed as ch (ch.path)}
          <div class="dds-row">
            <span class="mono dds-loc" dir="ltr">{ch.path}</span>
            <span class="mono dds-dim" dir="ltr">{ch.previousValue} →</span>
            <span class="mono dds-val" dir="ltr">{ch.currentValue}</span>
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if logStopLinks.length > 0}
    <div class="dds-card" data-testid="ide-log-stop-links">
      <div class="dds-head">
        <Icon name="terminal" size={14} />
        <span class="dds-title">Log lines linked to debugger stops</span>
      </div>
      <div class="dds-list">
        {#each logStopLinks as link (`${link.outputSeq}:${link.stopSeq}`)}
          <div class="dds-row">
            <span class="mono dds-dim" dir="ltr">log #{link.outputSeq}</span>
            <span class="mono dds-loc" dir="ltr">
              stop #{link.stopSeq}{link.file ? ` · ${link.file}:${link.line ?? 1}` : ''}
            </span>
            {#if onjumptostop}
              <button
                type="button"
                class="btn small ghost"
                onclick={() => onjumptostop(link.stopSeq, link.file, link.line)}
              >
                Jump to stop
              </button>
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {/if}
</section>

<style>
  .dds-root { display: flex; flex-direction: column; gap: 8px; }
  .dds-card { display: flex; flex-direction: column; gap: 6px; padding: 8px 10px; border-radius: var(--radius-m); border: 1px solid var(--border); background: var(--surface-2); }
  .dds-warn { border-color: var(--warning); background: var(--warning-soft); }
  .dds-head { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; color: var(--text); }
  .dds-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .dds-copy { margin: 0; font-size: var(--fs-xs); color: var(--text); }
  .dds-dim { font-size: var(--fs-xs); color: var(--text-dim); }
  .dds-list { display: flex; flex-direction: column; gap: 4px; }
  .dds-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 4px 6px; border-radius: var(--radius-s); background: var(--surface); }
  .dds-loc { font-size: var(--fs-xs); color: var(--accent-text); }
  .dds-val { font-size: var(--fs-xs); color: var(--text); }
  .dds-check { display: inline-flex; align-items: center; gap: 6px; }
  .dds-badges { display: flex; align-items: center; gap: 4px; margin-inline-start: auto; }
</style>
