<script lang="ts">
  // Above a runtime thread's composer: background work the agent started that
  // is still running, the messages waiting in the thread's (durable,
  // server-side) queue — Send now (into the running turn, where the agent
  // takes it; it never stops the turn), Edit, Remove — and, on a closed thread, the
  // "Revive" line for a closed or dormant agent. The background line has
  // "Stop all" (confirmed, naming how many): the composer's Stop ends only a turn.
  import { SvelteSet } from 'svelte/reactivity';
  import { announceShown } from '../../../lib/announce.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { plural } from '../../../lib/plural';
  import {
    pausedQueueSummary, planQueueRows, queuedLabel,
    resumeAllServerQueuedPrompts, resumeServerQueuedPrompt,
    type PlannedQueueRow,
  } from './queueRows';
  import { fetchQueueDependencies, setQueueDependencies } from './queueApi';
  import { detectSteeringConflicts } from './steeringConflict';
  import { pausedQueue, type PausedDependentPrompt } from './pausedQueue.svelte';
  import { stopSummary } from './taskStop';
  import { taskStops } from './taskStops.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';
  import type { PromptDelivery, QueuedPrompt } from '../../../lib/api/types';
  import { backgroundStripText, type AgentTask } from './agentTasks';
  import { isSubagentTask } from './liveStatus';
  import { toastError } from '../../../lib/toastError';
  import { runtimeThreads, type QueuedExecutionSettings } from './runtimeThreads.svelte';
  import { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';

  import type { ComposerFile } from './runtimeComposer';

  interface Props {
    sessionId: string;
    /** Running background work (agentTasks.ts), oldest first. */
    background: AgentTask[];
    /** Show every task (Threads: Thread details' Agents & tasks). */
    onshowtasks?: () => void;
    queued: QueuedPrompt[];
    running: boolean;
    waiting: boolean;
    canSteer: boolean;
    closed: boolean;
    dormant: boolean;
    reopening: boolean;
    /** Active composer draft text when running, used to warn about steering conflicts (OT-03.05). */
    steeringDraft?: string;
    /** True when the host banner stack renders the steering conflict warning above the fold. */
    hideSteeringConflict?: boolean;
    onreopen: () => void;
    /** Put a queued message (and its attachments + explicit execution settings) back in the composer. */
    onedit: (text: string, attachments: ComposerFile[], targetSessionId: string, settings?: QueuedExecutionSettings) => void;
  }
  let { sessionId, background: all, onshowtasks, queued, running, waiting, canSteer, closed, dormant, reopening, steeringDraft = '', hideSteeringConflict = false, onreopen, onedit }: Props = $props();
  /** Commands and timers only: subagents are on the waiting line under the timeline. */
  const background = $derived(all.filter((b) => !isSubagentTask(b)));
  const bgText = $derived(backgroundStripText(background));
  const bgTitle = $derived(background.map((b) => b.label).join('\n'));
  /** The tasks the daemon can stop one by one (not a swarm member or a turn's own subagent). */
  const stoppable = $derived(background.filter((b) => b.stopId));
  const busyIds = new SvelteSet<string>();
  let stoppingAll = $state(false);
  // A phone (or one on its side) folds several queued messages into one line.
  const small = $derived(viewport.navDrawer);
  let showQueued = $state(false);
  let viewingId = $state<string | null>(null);
  const localPaused = $derived(pausedQueue.forSession(sessionId));
  const resumedIds = $derived(pausedQueue.resumedFor(sessionId));
  const dependenciesById = $derived(pausedQueue.dependenciesFor(sessionId));
  let serverDepsLoaded = $state(false);
  $effect(() => {
    const ids = queued.map((q) => q.id);
    pausedQueue.pruneServerResumed(sessionId, ids);
    if (ids.length === 0) {
      serverDepsLoaded = false;
      return;
    }
    let active = true;
    void fetchQueueDependencies(sessionId)
      .then((deps) => {
        if (!active) return;
        pausedQueue.syncServerDependencies(sessionId, deps);
        serverDepsLoaded = true;
      })
      .catch(() => {});
    return () => { active = false; };
  });
  const plan = $derived(
    planQueueRows(queued, {
      running,
      canSteer,
      resumedIds,
      dependenciesById,
      serverDependenciesLoaded: serverDepsLoaded,
      localPaused: localPaused.map((p) => ({
        id: p.id,
        text: p.text,
        attachments: p.attachments.length,
        created_at: p.created_at,
        dependsOn: p.dependsOn,
      })),
    }),
  );
  const pausedSummary = $derived(pausedQueueSummary(plan));
  const steeringConflict = $derived(
    running && canSteer && steeringDraft.trim() && queued.length > 0
      ? detectSteeringConflicts(
          sessionId,
          steeringDraft,
          queued.map((q) => ({ id: q.id, threadId: sessionId, text: q.text, error: q.error })),
        )
      : null,
  );
  const totalCount = $derived(queued.length + localPaused.length);
  const viewingQueued = $derived(
    viewingId
      ? (queued.find((q) => q.id === viewingId) ?? localPaused.find((p) => p.id === viewingId))
      : undefined,
  );
  const foldable = $derived(totalCount > (small ? 1 : 3));
  const foldQueued = $derived(foldable && !showQueued);
  const reason = $derived(closed || dormant ? 'Revive the agent to continue.'
    : waiting ? 'Waiting for your answer in the conversation.'
    : running ? 'Waiting for the current turn to end.' : 'Waiting for the agent.');
  let bulkBusy = $state(false);

  let destroyed = false;
  $effect(() => () => { destroyed = true; });

  async function stopAll(): Promise<void> {
    const ids = stoppable.map((b) => b.stopId!);
    if (ids.length === 0 || stoppingAll || (typeof destroyed === 'boolean' && destroyed)) return;
    const targetSessionId = sessionId;
    const what = ids.length === 1 ? `“${stoppable[0].label}”` : plural(ids.length, 'background task');
    const ok = await confirmer.ask(
      `Stop ${what}? ${ids.length === 1 ? 'It ends' : 'They end'} now; the agent itself and its conversation keep going.`,
      { title: 'Stop background work', confirmLabel: ids.length === 1 ? 'Stop it' : `Stop ${ids.length}`, danger: true },
    );
    if (!ok || stoppingAll || (typeof destroyed === 'boolean' && destroyed) || sessionId !== targetSessionId) return;
    stoppingAll = true;
    try {
      const tally = await taskStops.stopAll(targetSessionId, ids);
      if (!tally || (typeof destroyed === 'boolean' && destroyed)) return;
      const s = stopSummary(tally);
      if (s.ok) toasts.info(s.title, s.body);
      else toasts.error(s.title, s.body);
    } finally {
      stoppingAll = false;
    }
  }

  async function deliver(q: QueuedPrompt, delivery: PromptDelivery): Promise<void> {
    if (busyIds.has(q.id)) return;
    busyIds.add(q.id);
    const targetSessionId = sessionId;
    try {
      const result = await runtimeThreads.deliverQueued(targetSessionId, q.id, delivery);
      if (delivery === 'steer' && result.queued_id) toasts.info('Queued instead');
    } catch (e) {
      toastError(delivery === 'steer' ? 'Couldn’t send it into the turn' : delivery === 'queue' ? 'Couldn’t retry the queued message' : 'Couldn’t send it now', e);
    } finally {
      busyIds.delete(q.id);
    }
  }
  async function edit(q: QueuedPrompt): Promise<void> {
    if (busyIds.has(q.id)) return;
    busyIds.add(q.id);
    const targetSessionId = sessionId;
    try {
      const popped = await runtimeThreads.unqueue(targetSessionId, q.id);
      onedit(popped.text ?? q.text, popped.attachments, targetSessionId, popped.settings);
    } catch (e) {
      toastError('Couldn’t edit the queued message', e);
    } finally {
      busyIds.delete(q.id);
    }
  }
  async function requeueEntry(
    targetSessionId: string,
    text: string,
    atts: ComposerFile[],
    settings: QueuedExecutionSettings,
  ): Promise<void> {
    const images = atts.filter((a) => a.mime.startsWith('image/'));
    const files = atts.filter((a) => !a.mime.startsWith('image/'));
    await runtimeThreads.prompt(
      targetSessionId,
      {
        text,
        ...settings,
        delivery: 'queue',
        ...(images.length ? { images } : {}),
        ...(files.length ? { files } : {}),
      },
      atts,
    );
  }

  async function remove(q: QueuedPrompt): Promise<void> {
    if (busyIds.has(q.id)) return;
    busyIds.add(q.id);
    const targetSessionId = sessionId;
    try {
      const popped = await runtimeThreads.unqueue(targetSessionId, q.id);
      const restoreText = popped.text ?? q.text;
      const restoreAtts = popped.attachments;
      const restoreSettings = popped.settings ?? {};
      const epoch = runtimeDrafts.epoch;
      let restored = false;
      const showUndoToast = (isRetry = false, reason?: string): void => {
        toasts.push(
          isRetry ? 'error' : 'info',
          isRetry ? 'Couldn’t restore queued message' : 'Removed queued message',
          reason,
          isRetry ? 12000 : 7000,
          {
            action: isRetry
              ? {
                  label: 'Move to draft',
                  run: () => {
                    if (runtimeDrafts.epoch === epoch) onedit(restoreText, restoreAtts, targetSessionId, restoreSettings);
                  },
                }
              : {
                  label: 'Undo',
                  run: () => {
                    if (restored || runtimeDrafts.epoch !== epoch) return;
                    restored = true;
                    // Re-enqueue only the removed prompt atomically; if re-enqueue fails,
                    // keep the message and attachments recoverable via Move to draft.
                    void requeueEntry(targetSessionId, restoreText, restoreAtts, restoreSettings).catch((err) => {
                      restored = false;
                      showUndoToast(true, loadErrorText(err));
                    });
                  },
                },
          },
        );
      };
      showUndoToast(false);
    } catch (e) {
      toastError('Couldn’t remove the queued message', e);
    } finally {
      busyIds.delete(q.id);
    }
  }

  async function resumeRow(row: PlannedQueueRow): Promise<void> {
    if (busyIds.has(row.id)) return;
    busyIds.add(row.id);
    const targetSessionId = sessionId;
    try {
      if (row.source === 'server') {
        if (typeof setQueueDependencies === 'function') {
          await setQueueDependencies(targetSessionId, row.id, []);
        }
        await runtimeThreads.deliverQueued(targetSessionId, row.id, 'queue');
        pausedQueue.setDependencies(targetSessionId, row.id, []);
        pausedQueue.markServerResumed(targetSessionId, [row.id]);
      } else {
        await pausedQueue.resumeOne(targetSessionId, row.id, (entry) =>
          requeueEntry(targetSessionId, entry.text, entry.attachments, entry.settings),
        );
      }
    } catch (e) {
      toastError('Couldn’t resume paused prompt', e);
    } finally {
      busyIds.delete(row.id);
    }
  }

  async function rebindDependency(row: PlannedQueueRow, nextPrereqId: string): Promise<void> {
    if (busyIds.has(row.id) || nextPrereqId === row.id) return;
    busyIds.add(row.id);
    const targetSessionId = sessionId;
    try {
      if (row.source === 'server' && typeof setQueueDependencies === 'function') {
        await setQueueDependencies(targetSessionId, row.id, [nextPrereqId]);
      }
      pausedQueue.setDependencies(targetSessionId, row.id, [nextPrereqId]);
      const target = row.rebindCandidates.find((c) => c.id === nextPrereqId);
      toasts.info('Updated dependency', target ? `Now waiting on #${target.index}.` : 'Updated prerequisite.');
    } catch (e) {
      toastError('Couldn’t rebind dependency', e);
    } finally {
      busyIds.delete(row.id);
    }
  }

  async function removeDependency(row: PlannedQueueRow): Promise<void> {
    if (busyIds.has(row.id)) return;
    busyIds.add(row.id);
    const targetSessionId = sessionId;
    try {
      if (row.source === 'server' && typeof setQueueDependencies === 'function') {
        await setQueueDependencies(targetSessionId, row.id, []);
      }
      pausedQueue.setDependencies(targetSessionId, row.id, []);
      pausedQueue.markServerResumed(targetSessionId, [row.id]);
      toasts.info('Removed dependency', 'Prompt is now independent and retained in the queue.');
    } catch (e) {
      toastError('Couldn’t remove dependency', e);
    } finally {
      busyIds.delete(row.id);
    }
  }

  function openDependencyMenu(e: MouseEvent, row: PlannedQueueRow): void {
    const items: MenuItem[] = [
      ...row.rebindCandidates.map((c) => ({
        label: `Wait for #${c.index}: ${c.label}`,
        checked: row.dependsOn.includes(c.id),
        action: () => void rebindDependency(row, c.id),
      })),
      ...(row.canRemoveDependency
        ? [
            { separator: true },
            {
              label: 'Remove dependency (run independently)',
              action: () => void removeDependency(row),
            },
          ]
        : []),
    ];
    ctxMenu.show(e, items);
  }

  function editPausedLocal(entry: PausedDependentPrompt): void {
    const popped = pausedQueue.pop(sessionId, entry.id);
    if (!popped) return;
    onedit(popped.draftText || popped.text, popped.attachments, sessionId, popped.settings);
  }

  function discardPausedLocal(entry: PausedDependentPrompt): void {
    const popped = pausedQueue.pop(sessionId, entry.id);
    if (!popped) return;
    toasts.info('Discarded paused prompt');
  }

  async function resumeAllPaused(): Promise<void> {
    if (bulkBusy || plan.pausedCount === 0) return;
    bulkBusy = true;
    const targetSessionId = sessionId;
    const serverIds = [...plan.pausedServerIds];
    try {
      let resumedServerCount = 0;
      if (serverIds.length > 0) {
        if (typeof resumeAllServerQueuedPrompts === 'function') {
          const serverRes = await resumeAllServerQueuedPrompts({
            sessionId: targetSessionId,
            queuedIds: serverIds,
            clearServerDependencies: (sid, qid) =>
              typeof setQueueDependencies === 'function' ? setQueueDependencies(sid, qid, []) : Promise.resolve(),
            deliverQueued: (sid, qid) => runtimeThreads.deliverQueued(sid, qid, 'queue'),
            commitLocalResume: (sid, qid) => {
              pausedQueue.setDependencies(sid, qid, []);
              pausedQueue.markServerResumed(sid, [qid]);
            },
          });
          resumedServerCount = serverRes.resumedIds.length;
          if (serverRes.failedId) {
            toastError('Couldn’t resume paused prompt — remaining rows kept held', serverRes.error);
            return;
          }
        } else {
          for (const id of serverIds) {
            if (typeof setQueueDependencies === 'function') await setQueueDependencies(targetSessionId, id, []);
            await runtimeThreads.deliverQueued(targetSessionId, id, 'queue');
            pausedQueue.setDependencies(targetSessionId, id, []);
            pausedQueue.markServerResumed(targetSessionId, [id]);
            resumedServerCount++;
          }
        }
      }
      const res = await pausedQueue.resumeAll(targetSessionId, (entry) =>
        requeueEntry(targetSessionId, entry.text, entry.attachments, entry.settings),
      );
      if (res.failed) {
        toastError('Paused remaining prompts after a dispatch failure', res.error);
      } else if (resumedServerCount + res.resumed > 0) {
        toasts.info('Resumed paused prompts');
      }
    } catch (e) {
      toastError('Couldn’t resume paused prompts', e);
    } finally {
      bulkBusy = false;
    }
  }

  async function discardAllPaused(): Promise<void> {
    if (bulkBusy || plan.pausedCount === 0) return;
    bulkBusy = true;
    const targetSessionId = sessionId;
    const serverIds = [...plan.pausedServerIds];
    try {
      const droppedLocal = pausedQueue.discardAll(targetSessionId).length;
      let droppedServer = 0;
      for (const id of serverIds) {
        await runtimeThreads.unqueue(targetSessionId, id);
        droppedServer++;
      }
      const total = droppedLocal + droppedServer;
      if (total > 0) {
        toasts.info(`Discarded ${plural(total, 'paused prompt')}`);
      }
    } catch (e) {
      toastError('Couldn’t discard all paused prompts', e);
    } finally {
      bulkBusy = false;
    }
  }
</script>

{#if background.length > 0 && !closed}
  <div class="qb qb-bg" data-testid="runtime-background" data-count={background.length}>
    {#if onshowtasks}
      <button type="button" class="qb-btn" data-testid="runtime-background-show" title={bgTitle} aria-label="{bgText} — show agents and tasks" onclick={onshowtasks}>
        <span class="spinner" aria-hidden="true"></span>
        <span class="ellipsis" dir="auto">{bgText}</span>
        <Icon name="chevronRight" size={12} />
      </button>
    {:else}
      <span class="qb-btn" title={bgTitle}>
        <span class="spinner" aria-hidden="true"></span>
        <span class="ellipsis" dir="auto">{bgText}</span>
      </span>
    {/if}
    {#if stoppable.length > 0 && !taskStops.unsupported}
      <button
        type="button"
        class="btn small qb-stop"
        disabled={stoppingAll}
        aria-label={stoppable.length === 1 ? `Stop ${stoppable[0].label}` : `Stop all ${stoppable.length} background tasks`}
        title={stoppable.length === 1 ? `Stop ${stoppable[0].label}` : `Stop all ${stoppable.length} background tasks`}
        data-testid="runtime-background-stop-all"
        onclick={() => void stopAll()}
      >
        <Icon name="stop" size={12} />{stoppingAll ? 'Stopping…' : stoppable.length === 1 ? 'Stop' : 'Stop all'}
      </button>
    {/if}
  </div>
{/if}
{#if foldable}
  <button type="button" class="qb qb-fold" aria-expanded={showQueued} data-testid="runtime-queued-fold" onclick={() => (showQueued = !showQueued)}>
    <span class="ellipsis">{totalCount} queued messages · {plan.pausedCount > 0 ? `${plan.pausedCount} paused after failure` : queued.some((q) => q.error) ? 'Delivery failed' : reason}</span>
    <Icon name={showQueued ? 'chevronUp' : 'chevronDown'} size={12} />
  </button>
{/if}
{#if !hideSteeringConflict && steeringConflict?.hasConflict && steeringConflict.summary}
  <div class="qb qb-paused-banner" data-testid="runtime-steering-conflict" use:announceShown={{ text: steeringConflict.summary, assertive: false }}>
    <Icon name="warning" size={12} />
    <span class="ellipsis" dir="auto">{steeringConflict.summary}</span>
  </div>
{/if}
{#if pausedSummary && !foldQueued}
  <div class="qb qb-paused-banner" data-testid="runtime-queue-paused" use:announceShown={{ text: pausedSummary, assertive: false }}>
    <Icon name="warning" size={12} />
    <span class="ellipsis">{pausedSummary}</span>
    <button type="button" class="btn small qb-act" disabled={bulkBusy} data-testid="runtime-queue-resume-all" title="Resume paused dependent prompts" onclick={() => void resumeAllPaused()}>Resume</button>
    <button type="button" class="btn small ghost qb-act" disabled={bulkBusy} data-testid="runtime-queue-discard-paused" title="Discard all paused dependent prompts" onclick={() => void discardAllPaused()}>Discard paused</button>
  </div>
{/if}
{#if !foldQueued && totalCount > 0}
  <div class="qb-list">
    {#each plan.rows as v, i (v.id)}
      {@const serverItem = v.source === 'server' ? queued.find((q) => q.id === v.id) : undefined}
      {@const localItem = v.source === 'paused' ? localPaused.find((p) => p.id === v.id) : undefined}
      {@const text = serverItem?.text ?? localItem?.text ?? ''}
      {@const attCount = serverItem ? serverItem.attachments : (localItem?.attachments.length ?? 0)}
      {@const busy = bulkBusy || busyIds.has(v.id)}
      <div class="qb" class:qb-failed={v.error} class:qb-paused={v.paused} data-testid="runtime-queued" data-failed={v.error ? 'true' : undefined} data-paused={v.paused ? 'true' : undefined}>
        {#if totalCount > 1}<span class="qb-idx">#{i + 1}</span>{/if}
        <span class="qb-text">
          <button type="button" class="qb-preview ellipsis" disabled={busy} title={v.error ?? v.statusNote ?? reason} onclick={() => (viewingId = v.id)}>
            <bdi>{queuedLabel(text)}</bdi>{attCount ? ` (+${attCount})` : ''}
          </button>
          {#if v.error}<span class="qb-error" dir="auto" use:announceShown={{ text: v.error, assertive: true }} data-testid="runtime-queued-error">{v.error}</span>{/if}
          {#if v.paused && v.statusNote}<span class="qb-paused-note" dir="auto" data-testid="runtime-queued-paused-note">{v.statusNote}</span>{/if}
        </span>
        <!-- Send now steers into the running turn; never offered while paused behind a failed prompt. -->
        {#if serverItem && v.actions.includes('steer')}
          <button type="button" class="btn small qb-act" disabled={busy} title="Send it into the running turn — the agent reads it at its next step" onclick={() => void deliver(serverItem, 'steer')}>Send now</button>
        {/if}
        {#if serverItem && v.actions.includes('retry')}
          <button type="button" class="btn small qb-act" disabled={busy} title="Put it back in line — it is sent after the messages ahead of it" data-testid="runtime-queued-retry" onclick={() => void deliver(serverItem, 'queue')}>Send again</button>
        {/if}
        {#if v.actions.includes('resume')}
          <button type="button" class="btn small qb-act" disabled={busy} title="Resume this paused prompt" data-testid="runtime-queued-resume" onclick={() => void resumeRow(v)}>Resume</button>
        {/if}
        {#if v.canRebindDependency && (v.paused || v.dependsOn.length > 0)}
          <button type="button" class="btn small ghost qb-act" disabled={busy} aria-haspopup="menu" title="Rebind or remove prerequisite dependency while keeping this prompt" data-testid="runtime-queued-rebind" onclick={(e) => openDependencyMenu(e, v)}>Depends…</button>
        {/if}
        {#if v.canRemoveDependency}
          <button type="button" class="btn small ghost qb-act" disabled={busy} title="Remove dependency so this prompt runs independently" data-testid="runtime-queued-unlink" onclick={() => void removeDependency(v)}>Unlink</button>
        {/if}
        <button type="button" class="btn small qb-act" disabled={busy} onclick={() => { if (serverItem) void edit(serverItem); else if (localItem) editPausedLocal(localItem); }}>Edit</button>
        <button type="button" class="icon-btn qb-act" disabled={busy} aria-label={v.paused ? 'Discard paused prompt' : 'Remove queued message'} title={v.paused ? 'Discard' : 'Remove'} onclick={() => { if (serverItem) void remove(serverItem); else if (localItem) discardPausedLocal(localItem); }}>
          <Icon name="x" size={12} />
        </button>
      </div>
    {/each}
  </div>
{/if}
{#if closed || dormant}
  <div class="qb" data-testid="runtime-closed">
    <span class="ellipsis">{closed ? 'Closed — in History. Revive to continue this conversation.' : 'Agent stopped.'}</span>
    <button type="button" class="btn small qb-act" title={closed ? undefined : 'Start the agent again (your next message does this too)'} disabled={reopening} onclick={onreopen} data-testid="runtime-reopen">{reopening ? 'Reviving…' : 'Revive'}</button>
  </div>
{/if}

{#if viewingQueued}
  {@const full = viewingQueued}
  {@const fullLocal = 'draftText' in full ? full : undefined}
  {@const fullServer = 'draftText' in full ? undefined : full}
  {@const fullPlan = plan.rows.find((r) => r.id === full.id)}
  <Modal title={fullPlan?.paused ? 'Paused prompt' : 'Queued message'} width={520} onclose={() => (viewingId = null)}>
    <p class="qb-reason">{('error' in full && full.error) || fullPlan?.statusNote || reason}</p>
    <pre class="qb-full" dir="auto">{full.text}</pre>
    {#snippet footer()}
      <button type="button" class="btn small ghost" onclick={() => void copyWithToast(full.text, 'message')}>
        <Icon name="copy" size={12} />Copy
      </button>
      <button type="button" class="btn small" disabled={busyIds.has(full.id)} onclick={() => { if (fullServer) void edit(fullServer); else if (fullLocal) editPausedLocal(fullLocal); viewingId = null; }}>Edit in composer</button>
      <button type="button" class="btn small primary" onclick={() => (viewingId = null)}>Close</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .qb-list {
    max-block-size: min(240px, 28dvh);
    overflow-y: auto;
    overscroll-behavior: contain;
  }
  .qb {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    padding-block: 4px;
    padding-inline: 10px 6px;
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .qb-bg {
    padding-inline-end: 4px;
  }
  .qb-btn {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    min-inline-size: 0;
    padding: 0;
    border: none;
    background: transparent;
    color: inherit;
    text-align: start;
    font: inherit;
  }
  button.qb-btn {
    cursor: pointer;
  }
  button.qb-btn:hover {
    color: var(--text);
  }
  .qb-stop {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .qb-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .qb .ellipsis {
    flex: 1;
    min-width: 0;
  }
  .qb-text {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-inline-size: 0;
  }
  .qb-text .ellipsis {
    max-inline-size: 100%;
  }
  .qb-idx {
    flex: none;
    padding: 0 4px;
    border-radius: var(--radius-s);
    background: var(--surface-3);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .qb-preview {
    inline-size: 100%;
    border: 0;
    padding: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .qb-preview:hover {
    color: var(--text);
    text-decoration: underline;
  }
  .qb-full {
    unicode-bidi: plaintext;
    margin: 0;
    max-block-size: 360px;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font: inherit;
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .qb-reason {
    margin-block: 0 var(--sp-4);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .qb-error {
    color: var(--danger);
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .qb-paused-banner {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .qb-paused {
    border-inline-start: 2px solid var(--warning);
  }
  .qb-paused-note {
    color: var(--warning);
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .qb .spinner {
    --spinner-size: 11px;
  }
  .qb-fold {
    inline-size: 100%;
    border: 0;
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .qb-fold:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  @media (pointer: coarse) {
    .qb-preview,
    .qb-act,
    .qb-stop,
    .qb-fold {
      min-block-size: var(--hit-min);
      min-inline-size: var(--hit-min);
    }
  }
</style>
