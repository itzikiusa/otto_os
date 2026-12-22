<!--
  A thread opened from this one, live in the parent's timeline (T3 Code's
  SubagentTimelineLink in V2LifecycleRow.tsx, MIT, Copyright (c) 2026 T3
  Tools Inc.): provider · model · effort · status · elapsed · its latest
  activity while it works and its answer's first line once it ends, with
  Stop and Open (a tab in the right panel; ⌘-click: the main view). The same card for a child a person asked, one
  the agent opened (`otto.thread_open`), on every runtime provider. It
  follows the child's own session events (runtimeViews keeps its projection
  live while the card is mounted; no polling). Clicking the row shows the
  child's last answer here, read-only. Stop stops what the child actually
  runs (its turn, else its background work) and says what happened. A child
  a PERSON asked hands its answer to them, not to this thread's agent: once
  it answered, "Send the answer to <agent>" passes it on in one click.
-->
<script lang="ts">
  import { getContext, untrack } from 'svelte';
  import Markdown from '../../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import { formatEffortShort, formatModelLabel } from '../../../lib/providerModels';
  import { harnessLabel } from '../../../lib/providers';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { now } from '../../../lib/stores/now.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { toastError } from '../../../lib/toastError';
  import { formatDuration } from './workLog';
  import { toasts } from '../../../lib/toast.svelte';
  import { activityOf, answerItemsOf, childOf, childState, elapsedMs, firstLine, removedLine, removedState, rowTone, type RemovedKid } from './childThreads';
  import { formatStructuredReply } from './formatStructuredReply';
  import { answerHandoff } from './askAgents';
  import { stopThreadWork } from './taskStops.svelte';
  import { mainViewKey, OPEN_CHILD_CTX, openChildThread, READ_ONLY_CTX } from './childNav';
  import RuntimeAgentRow from './RuntimeAgentRow.svelte';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { workerDisclosure } from './workerDisclosure.svelte';
  import { threadMeta } from '../threadMeta.svelte';

  interface Props {
    id: string;
    /** What the opener said about it (an agent's `thread_open` input), until its row loads. */
    hint?: { provider?: string | null; title?: string | null; model?: string | null; effort?: string | null };
    /** Its parent's agent removed it: what it left in the parent's timeline (no live row to follow). */
    removed?: RemovedKid;
  }
  let { id, hint = {}, removed }: Props = $props();
  /** In a read-only host (a workflow step) the card doesn't stop or hand over;
   *  when the host opts in via `OPEN_CHILD_CTX`, clicking opens the sub-thread in-pane. */
  const readOnly = getContext<(() => boolean) | undefined>(READ_ONLY_CTX);
  const openChild = getContext<(() => ((id: string) => void) | undefined) | undefined>(OPEN_CHILD_CTX);
  const hostOpen = $derived(openChild?.());

  let gone = $state(false);
  let loadError = $state<string | null>(null);
  let retryTick = $state(0);
  const disclosure = workerDisclosure(() => `child:${id}`, () => false);
  const open = $derived(disclosure.open);
  let stopping = $state(false);

  const s = $derived(runtimeThreads.get(id));
  const p = $derived(runtimeViews.projections[id] ?? null);
  const childRemoved = $derived(runtimeThreads.removed(id));
  const isGone = $derived(gone || childRemoved);
  const needsLiveView = $derived(
    !s ||
      s.status === 'working' ||
      s.status === 'starting' ||
      s.status === 'awaiting_permission' ||
      (s.background_tasks?.length ?? 0) > 0,
  );

  $effect(() => {
    const child = id;
    if (removed || isGone) return;
    if (!needsLiveView && !open) return;
    return untrack(() => runtimeViews.open(child));
  });
  $effect(() => {
    void retryTick;
    const child = id;
    if (removed || isGone || untrack(() => runtimeThreads.get(child))) return;
    loadError = null;
    untrack(() =>
      void runtimeThreads.loadOne(child).catch((e: unknown) => {
        const status = (e as { status?: unknown } | null)?.status;
        if (status === 404) gone = true;
        else loadError = loadErrorText(e);
      }),
    );
  });

  const st = $derived(childState(s, p));
  const provider = $derived(s?.provider ?? hint.provider ?? null);
  const model = $derived.by(() => {
    const m = s?.model ?? hint.model ?? null;
    return m && provider ? formatModelLabel(provider, m, auth.meta) : null;
  });
  const sub = $derived([model, hint.effort ? formatEffortShort(hint.effort) : null].filter(Boolean).join(' · ') || null);
  const name = $derived(s?.title ?? hint.title ?? (provider ? harnessLabel(provider) : 'Thread'));
  const flowWorker = $derived(s?.meta?.source === 'thread_flow');
  const reply = $derived.by(() => {
    const overlay = runtimeViews.liveItems.get(id);
    return answerItemsOf(p && overlay ? { ...p, items: p.items.map((i) => overlay[i.id] ?? i) } : p);
  });
  const streaming = $derived(reply.some((i) => i.streaming));
  const answer = $derived(formatStructuredReply(reply.map((i) => i.text.trim()).join('\n\n'), flowWorker, streaming));
  const live = $derived(st.tone === 'working' || st.tone === 'starting' || st.tone === 'background' || st.tone === 'needs-you');
  /** Asked by a person: its answer is the person's to pass on (the agent path wakes the parent itself). */
  const parent = $derived(childOf(s));
  const parentRow = $derived(!flowWorker && parent?.by === 'person' ? runtimeThreads.get(parent.id) : null);
  const parentAgent = $derived(parentRow ? harnessLabel(parentRow.provider).replace(/ Code$/, '') : null);
  let handing = $state(false);
  let handed = $state(false);
  const line = $derived(isGone ? 'This thread was deleted' : loadError ? loadError : live ? activityOf(p) : firstLine(answer) || null);
  const elapsed = $derived.by(() => {
    const ms = elapsedMs(p, now());
    return ms === null ? null : formatDuration(ms);
  });

  async function stop(): Promise<void> {
    if (stopping) return;
    stopping = true;
    try {
      // Only background work left (a finished child's server too): no turn to interrupt.
      await stopThreadWork(id, { turnRunning: live && st.tone !== 'background', taskIds: (s?.background_tasks ?? []).map((b) => b.id) });
    } catch (e) {
      toastError('Couldn’t stop that thread', e);
    } finally {
      stopping = false;
    }
  }

  async function handOver(): Promise<void> {
    if (!parentRow || handing || !answer) return;
    handing = true;
    try {
      await runtimeThreads.prompt(parentRow.id, { text: answerHandoff(name, answer), delivery: 'queue' });
      handed = true;
      toasts.success(`Sent the answer to ${parentAgent}`);
    } catch (e) {
      toastError(`Couldn’t send the answer to ${parentAgent}`, e);
    } finally {
      handing = false;
    }
  }
</script>

{#if removed}
  {@const rs = removedState(removed)}
  <div class="rc" data-testid="runtime-child-{id}" data-state={rs.tone}>
    <RuntimeAgentRow {provider} name={hint.title ?? removed.title} {sub} tone={rowTone(rs.tone)} status={rs.label} elapsed={null} result={removedLine(removed)} expanded={false} testid="runtime-child-row-{id}" />
  </div>
{:else}
<div class="rc" data-testid="runtime-child-{id}" data-state={st.tone}>
  <RuntimeAgentRow
    {provider}
    {name}
    {sub}
    tone={isGone ? 'off' : loadError ? 'failed' : rowTone(st.tone)}
    status={isGone ? 'Deleted' : loadError ? 'Unavailable' : st.label}
    {elapsed}
    result={line}
    expanded={open}
    ontoggle={answer || (!p && !live && !isGone && !loadError && !!s) ? () => { disclosure.open = !open; if (open) threadMeta.markSeen(id); } : undefined}
    onstop={(live || s?.background_tasks?.length) && !isGone && !loadError && s?.status !== 'closed' && !stopping && !readOnly?.() ? () => void stop() : undefined}
    onrow={isGone || loadError || (!hostOpen && readOnly?.()) ? undefined : (e) => (hostOpen ? hostOpen(id) : openChildThread(id, mainViewKey(e)))}
    testid="runtime-child-row-{id}"
  />
  {#if loadError && !isGone}
    <LoadState what="this thread" variant="compact" loading={false} error={loadError} empty={false} onretry={() => { loadError = null; retryTick += 1; }} />
  {/if}
  {#if parentRow && parentRow.status !== 'closed' && answer && !live && !isGone && !readOnly?.()}
    <button
      type="button"
      class="btn small ghost rc-hand"
      disabled={handing || handed}
      title="This answer came back to you, not to {parentAgent}. Send it to {parentAgent} as your next message."
      data-testid="runtime-child-handover-{id}"
      onclick={() => void handOver()}
    >
      {handed ? `Sent to ${parentAgent}` : handing ? 'Sending…' : `Send the answer to ${parentAgent}`}
    </button>
  {/if}
  {#if open && answer}
    <div class="rc-answer" dir="auto" aria-label="{name}: last answer" data-testid="runtime-child-answer-{id}">
      <Markdown md={answer} {streaming} />
    </div>
  {/if}
</div>
{/if}

<style>
  .rc {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
  }
  .rc-hand {
    align-self: flex-start;
  }
  /* The settled answer reads as prose under its row, not as a second box. */
  .rc-answer {
    padding-block: 2px 10px;
    padding-inline: 36px 8px;
    color: var(--text);
    overflow-wrap: anywhere;
  }
</style>
