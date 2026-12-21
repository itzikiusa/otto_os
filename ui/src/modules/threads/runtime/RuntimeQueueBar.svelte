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
  import { confirmer } from '../../../lib/confirm.svelte';
  import { plural } from '../../../lib/plural';
  import { queuedLabel, queuedRow } from './queueRows';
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
    onreopen: () => void;
    /** Put a queued message (and its attachments + explicit execution settings) back in the composer. */
    onedit: (text: string, attachments: ComposerFile[], targetSessionId: string, settings?: QueuedExecutionSettings) => void;
  }
  let { sessionId, background: all, onshowtasks, queued, running, waiting, canSteer, closed, dormant, reopening, onreopen, onedit }: Props = $props();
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
  const viewingQueued = $derived(viewingId ? queued.find((q) => q.id === viewingId) : undefined);
  const foldable = $derived(queued.length > (small ? 1 : 3));
  const foldQueued = $derived(foldable && !showQueued);
  const reason = $derived(closed || dormant ? 'Revive the agent to continue.'
    : waiting ? 'Waiting for your answer in the conversation.'
    : running ? 'Waiting for the current turn to end.' : 'Waiting for the agent.');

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
    <span class="ellipsis">{queued.length} queued messages · {queued.some((q) => q.error) ? 'Delivery failed' : reason}</span>
    <Icon name={showQueued ? 'chevronUp' : 'chevronDown'} size={12} />
  </button>
{/if}
{#if !foldQueued && queued.length}
  <div class="qb-list">
    {#each queued as q, i (q.id)}
      {@const busy = busyIds.has(q.id)}
      {@const v = queuedRow(q, { running, canSteer })}
      <div class="qb" class:qb-failed={v.error} data-testid="runtime-queued" data-failed={v.error ? 'true' : undefined}>
        {#if queued.length > 1}<span class="qb-idx">#{i + 1}</span>{/if}
        <span class="qb-text">
          <button type="button" class="qb-preview ellipsis" disabled={busy} title={v.error ?? reason} onclick={() => (viewingId = q.id)}>
            <bdi>{queuedLabel(q.text)}</bdi>{q.attachments ? ` (+${q.attachments})` : ''}
          </button>
          {#if v.error}<span class="qb-error" dir="auto" use:announceShown={{ text: v.error, assertive: true }} data-testid="runtime-queued-error">{v.error}</span>{/if}
        </span>
        <!-- Send now steers into the running turn; it never stops it (Stop does that). -->
        {#if v.actions.includes('steer')}
          <button type="button" class="btn small qb-act" disabled={busy} title="Send it into the running turn — the agent reads it at its next step" onclick={() => void deliver(q, 'steer')}>Send now</button>
        {/if}
        {#if v.actions.includes('retry')}
          <button type="button" class="btn small qb-act" disabled={busy} title="Put it back in line — it is sent after the messages ahead of it" data-testid="runtime-queued-retry" onclick={() => void deliver(q, 'queue')}>Send again</button>
        {/if}
        <button type="button" class="btn small qb-act" disabled={busy} onclick={() => void edit(q)}>Edit</button>
        <button type="button" class="icon-btn qb-act" disabled={busy} aria-label="Remove queued message" title="Remove" onclick={() => void remove(q)}>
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
  <Modal title="Queued message" width={520} onclose={() => (viewingId = null)}>
    <p class="qb-reason">{full.error ?? reason}</p>
    <pre class="qb-full" dir="auto">{full.text}</pre>
    {#snippet footer()}
      <button type="button" class="btn small ghost" onclick={() => void copyWithToast(full.text, 'message')}>
        <Icon name="copy" size={12} />Copy
      </button>
      <button type="button" class="btn small" disabled={busyIds.has(full.id)} onclick={() => { void edit(full); viewingId = null; }}>Edit in composer</button>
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
