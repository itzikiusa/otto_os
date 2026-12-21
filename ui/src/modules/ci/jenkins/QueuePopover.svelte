<script lang="ts">
  // The queue / agents popover the list pane's strip opens (design §3):
  // what is waiting and why ("Waiting for next available executor on
  // ‘linux’"), and every agent with its state. Anchored above the strip,
  // clamped into the window, height capped against window.innerHeight;
  // Esc, an outside click and Close return focus to the strip.
  import { untrack } from 'svelte';
  import { dialogFocus } from '../../../lib/dialogFocus';
  import { effectiveCssZoom, measureNaturalPanelSize } from '../../../lib/anchorPlace';
  import { ui } from '../../../lib/stores/ui.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { api } from '../../../lib/api/client';
  import { confirmProd, isProdEnv } from '../../../lib/confirmProd';
  import { jobLabel } from '../../../lib/jenkins/replayModel';
  import { toastError } from '../../../lib/toastError';
  import { toasts } from '../../../lib/toast.svelte';
  import { now } from '../../../lib/stores/now.svelte';
  import type { Environment, JenkinsStatusExt } from '../../../lib/api/types';
  import { computePopoverPlacement, durationText } from './jenkinsModel';
  import {
    computeQueueWaitByLabel,
    describeQueueCancelOutcome,
    queueInputsFromJenkinsQueue,
    type QueueCancelOutcome,
  } from '../p5InsightsModel';
  import { plural } from '../../../lib/plural';

  interface Props {
    status: JenkinsStatusExt | null;
    controller?: string;
    controllerName?: string;
    controllerEnv?: Environment;
    loading?: boolean;
    error?: string;
    onretry?: () => void;
    onmorequeue?: () => void;
    onmoreagents?: () => void;
    onopenbuild?: (job: string, number: number) => void;
    oncancelled?: () => void;
    loadingMore?: boolean;
    anchor: HTMLElement;
    onclose: () => void;
  }
  let {
    status,
    controller,
    controllerName,
    controllerEnv,
    loading = false,
    error = '',
    onretry,
    onmorequeue,
    onmoreagents,
    onopenbuild,
    oncancelled,
    loadingMore = false,
    anchor,
    onclose,
  }: Props = $props();

  let cancelingId = $state<number | null>(null);
  let cancelNotice = $state<{
    tone: 'ok' | 'warn' | 'neutral';
    headline: string;
    nextStep?: string;
    startedJob?: string;
    startedNumber?: number;
  } | null>(null);

  const labelWaits = $derived.by(() => {
    if (!status || status.queue.length === 0) return [];
    const binding = {
      buildId: controller ?? 'jenkins-queue',
      revision: 'queue',
      attempt: 1,
      provider: 'jenkins' as const,
    };
    const inputs = queueInputsFromJenkinsQueue(binding, status.queue, now());
    return computeQueueWaitByLabel(binding, inputs).labels;
  });

  async function cancelQueueItem(queueId: number, task: string): Promise<void> {
    if (!controller || cancelingId !== null) return;
    const isProd = controllerEnv ? isProdEnv(controllerEnv) : false;
    if (isProd && controllerEnv) {
      const ok = await confirmProd({
        env: controllerEnv,
        where: `${jobLabel(task)} (queue #${queueId}) on ${controllerName ?? controller}`,
        verb: 'Cancel queued item',
        what: `queued item #${queueId} for ${jobLabel(task)}`,
        typed: jobLabel(task),
        danger: true,
      });
      if (!ok) return;
    }
    cancelingId = queueId;
    cancelNotice = null;
    try {
      const outcome = await api.post<QueueCancelOutcome>(
        `/jenkins/controllers/${encodeURIComponent(controller)}/queue/${queueId}/cancel`,
        { job: task, confirm_name: task },
      );
      const desc = describeQueueCancelOutcome(outcome);
      cancelNotice = {
        ...desc,
        startedJob: outcome.status === 'already_started' ? outcome.task : undefined,
        startedNumber: outcome.status === 'already_started' ? outcome.build_number : undefined,
      };
      if (outcome.status === 'cancelled') {
        toasts.info('Queued item canceled', desc.headline);
      }
      oncancelled?.();
    } catch (e) {
      toastError('Couldn’t cancel queued item', e);
    } finally {
      cancelingId = null;
    }
  }

  const W = 340;
  let el = $state<HTMLDivElement | null>(null);
  let x = $state(8);
  let y = $state(8);
  let maxH = $state(320);

  function updatePlacement(): void {
    const z = effectiveCssZoom(el ?? anchor);
    const r = anchor.getBoundingClientRect();
    const naturalH = el ? measureNaturalPanelSize(el).height : 0;
    const placed = computePopoverPlacement(
      { left: r.left / z, top: r.top / z, bottom: r.bottom / z },
      { width: window.innerWidth / z, height: window.innerHeight / z },
      naturalH,
      W,
    );
    x = placed.x;
    y = placed.y;
    maxH = placed.maxH;
  }

  $effect(() => {
    void status;
    void error;
    void loading;
    const node = el;
    let raf = 0;
    const schedule = () => {
      if (raf) return;
      raf = requestAnimationFrame(() => {
        raf = 0;
        updatePlacement();
      });
    };
    updatePlacement();
    schedule();
    window.addEventListener('resize', schedule);
    window.addEventListener('scroll', schedule, true);
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(schedule) : null;
    ro?.observe(anchor);
    if (node) ro?.observe(node);
    return () => {
      if (raf) cancelAnimationFrame(raf);
      window.removeEventListener('resize', schedule);
      window.removeEventListener('scroll', schedule, true);
      ro?.disconnect();
    };
  });
  $effect(() => {
    untrack(() => ui.pushModal());
    return () => untrack(() => ui.popModal());
  });
  const detailsReady = $derived(!!status && !status.summary_only);
  const queueTotal = $derived(status ? (status.queue_count ?? status.queue.length) : 0);
  const agentsTotal = $derived(status ? (status.agents_total ?? status.agents.agents.length) : 0);
  const online = $derived(status ? (status.agents_online ?? status.agents.agents.filter((a) => !a.offline).length) : 0);
</script>

<button type="button" class="pop-backdrop" aria-label="Close" onclick={onclose}></button>
<div class="pop" role="dialog" aria-modal="true" aria-label="Queue and agents" use:dialogFocus={onclose} bind:this={el} style="left: {x}px; top: {y}px; max-height: {maxH}px;" data-testid="jk-queue-popover">
  <header class="pop-head">
    <h2>{status ? `Queue ${queueTotal}` : 'Queue and agents'}</h2>
    <button type="button" class="icon-btn" aria-label="Close" title="Close" onclick={onclose}><Icon name="x" size={14} /></button>
  </header>
  {#if error}
    <div class="pop-err">
      <LoadState variant="compact" what="queue and agents" {error} empty={!detailsReady} {onretry} />
    </div>
  {/if}
  {#if loading && !detailsReady}
    <div class="pop-err">
      <LoadState variant="compact" what="queue and agents" loading empty rows={3} />
    </div>
  {:else if detailsReady && status}
    {#if cancelNotice}
      <div class="cancel-notice" class:warn={cancelNotice.tone === 'warn'} data-testid="jk-queue-cancel-notice">
        <span>{cancelNotice.headline}</span>
        {#if cancelNotice.nextStep}<span class="why">{cancelNotice.nextStep}</span>{/if}
        {#if cancelNotice.startedJob && cancelNotice.startedNumber && onopenbuild}
          <button
            type="button"
            class="btn link small"
            onclick={() => {
              onopenbuild(cancelNotice!.startedJob!, cancelNotice!.startedNumber!);
              onclose();
            }}
          >
            Open #{cancelNotice.startedNumber}
          </button>
        {/if}
      </div>
    {/if}
    {#if status.queue.length === 0}
      <p class="none">Nothing is waiting.</p>
    {:else}
      {#if labelWaits.length > 0}
        <div class="wait-by-label" data-testid="jk-queue-wait-labels">
          {#each labelWaits as lw (lw.label)}
            <span class="why">{lw.label}: max {durationText(lw.maxWaitMs)} ({lw.waitingCount})</span>
          {/each}
        </div>
      {/if}
      <ul>
        {#each status.queue as q (q.id)}
          <li>
            <div class="q-row">
              <span class="name">{q.task}</span>
              {#if controller}
                <button
                  type="button"
                  class="btn link small"
                  disabled={cancelingId === q.id}
                  onclick={() => void cancelQueueItem(q.id, q.task)}
                  data-testid="jk-queue-cancel-{q.id}"
                >
                  {cancelingId === q.id ? 'Canceling…' : 'Cancel'}
                </button>
              {/if}
            </div>
            <span class="why">{q.why ?? 'Waiting'}{q.stuck ? ' · stuck' : q.blocked ? ' · blocked' : ''}</span>
          </li>
        {/each}
      </ul>
      {#if status.queue_has_more && onmorequeue}
        <button type="button" class="btn link small more-btn" disabled={loadingMore} onclick={onmorequeue}>
          {loadingMore ? 'Loading more queue items…' : `Load more queue items (${status.queue.length} of ${queueTotal})`}
        </button>
      {/if}
    {/if}
    <h2 class="sub">Agents {online}/{agentsTotal} online · {status.agents.busy_executors}/{status.agents.total_executors} executors busy</h2>
    <ul>
      {#each status.agents.agents as a (a.name)}
        <li>
          <span class="name">{a.name}</span>
          <span class="why" class:bad={a.offline}>
            {a.offline ? (a.temporarily_offline ? 'Marked offline' : 'Offline') : a.idle ? 'Idle' : 'Busy'} · {plural(a.executors, 'executor')}{a.labels.length ? ` · ${a.labels.join(', ')}` : ''}{a.offline_reason ? ` · ${a.offline_reason}` : ''}
          </span>
        </li>
      {/each}
    </ul>
    {#if status.agents_has_more && onmoreagents}
      <button type="button" class="btn link small more-btn" disabled={loadingMore} onclick={onmoreagents}>
        {loadingMore ? 'Loading more agents…' : `Load more agents (${status.agents.agents.length} of ${agentsTotal})`}
      </button>
    {/if}
  {/if}
</div>

<style>
  .pop-backdrop {
    position: fixed;
    inset: 0;
    z-index: var(--z-popover-backdrop);
    background: transparent;
    border: 0;
    padding: 0;
    cursor: default;
  }
  .pop {
    position: fixed;
    z-index: var(--z-popover);
    width: min(340px, calc(100vw - 16px));
    overflow-y: auto;
    padding: 8px 12px 10px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    box-shadow: var(--glass-shadow);
  }
  .pop-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .pop-err {
    margin-block: 6px;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .sub {
    margin-top: 10px;
  }
  ul {
    list-style: none;
    margin: 4px 0 0;
    padding: 0;
  }
  li {
    display: flex;
    flex-direction: column;
    padding: 4px 0;
    border-bottom: 1px solid var(--separator);
  }
  li:last-child {
    border-bottom: 0;
  }
  .name {
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .why,
  .none {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .none {
    margin: 4px 0 0;
  }
  .why.bad {
    color: var(--danger);
  }
  .more-btn {
    margin-top: 4px;
    padding-inline: 0;
  }
  .q-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .wait-by-label {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 4px;
  }
  .cancel-notice {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-block: 6px;
    padding-block: 6px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
  }
  .cancel-notice.warn {
    border-color: var(--warning);
    color: var(--warning);
  }
</style>
