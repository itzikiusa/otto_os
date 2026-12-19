<script lang="ts">
  // A subagent the agent launched (Claude's Agent / Task tool) as one compact
  // row (RuntimeAgentRow, shared with the agent's thread_open calls): name,
  // type, status, elapsed time and one line — its live last step while it
  // runs, its result once done; expanded, its own messages and tool calls
  // (the items whose `parent_item_id` is this card) plus its final answer.
  // A background subagent keeps running after its turn ended; the card says
  // so until its task finishes.
  import { getContext } from 'svelte';
  import type { TurnItem } from '../../../lib/api/types';
  import { copyWithToast } from '../../../lib/clipboard';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { plural } from '../../../lib/plural';
  import Markdown from '../../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import { now } from '../../../lib/stores/now.svelte';
  import { threads } from '../threadsStore.svelte';
  import { threadsChrome } from '../threadsChrome.svelte';
  import { READ_ONLY_CTX } from './childNav';
  import RuntimeAgentRow from './RuntimeAgentRow.svelte';
  import RuntimeWorkRow from './RuntimeWorkRow.svelte';
  import RuntimeSwarmWork from './RuntimeSwarmWork.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { taskStops } from './taskStops.svelte';
  import { workLabel } from './timeline';
  import { workerDisclosure } from './workerDisclosure.svelte';
  import { backgroundTasks } from './backgroundTasks';
  import { runtimeThreads } from './runtimeThreads.svelte';

  type SubagentItem = Extract<TurnItem, { type: 'subagent' }>;
  interface Props {
    /** Its thread (an Antigravity swarm member's work is read from the daemon). */
    sessionId?: string;
    item: SubagentItem;
    /** Its own activity, in order. */
    activity: TurnItem[];
    /** Live `command_output.delta` text by item id. */
    output?: Record<string, string>;
  }
  let { sessionId = '', item, activity, output = {} }: Props = $props();

  const readOnly = getContext<(() => boolean) | undefined>(READ_ONLY_CTX);
  const disclosure = workerDisclosure(() => `native:${sessionId}:${item.id}`, () => false);
  const open = $derived(disclosure.open);
  let attemptedForceKey = '';
  /** agy's swarm member: its work is on disk, not in the item stream. */
  const swarm = $derived(item.tool_name === 'swarm' && !!sessionId);
  const running = $derived(item.status === 'running' || item.status === 'pending' || item.status === 'waiting');
  const provider = $derived(sessionId ? (runtimeThreads.get(sessionId)?.provider ?? null) : null);
  const bgList = $derived(
    sessionId ? backgroundTasks(runtimeViews.projections[sessionId], runtimeThreads.get(sessionId)) : [],
  );
  const bgTask = $derived(bgList.find((bg) => (bg.item_id ?? bg.id) === item.id) ?? null);
  $effect(() => {
    if (!open || !sessionId) return;
    if (item.detail_omitted) {
      void runtimeViews.ensureItemDetail(sessionId, item.id);
      return;
    }
    const fKey = `${sessionId}:${item.id}`;
    if (!running && !item.prompt && !item.output && !item.error && attemptedForceKey !== fKey) {
      attemptedForceKey = fKey;
      void runtimeViews.ensureItemDetail(sessionId, item.id, { force: true });
    }
  });
  const queued = $derived(item.status === 'pending' || (item.tool_name === 'spawn_agent' && item.status === 'running' && !bgTask));
  const statusText = $derived(
    item.status === 'waiting' ? 'Needs you' : queued ? 'Queued' :
      running ? 'Working' : item.status === 'completed' ? 'Done' : item.status === 'failed' ? 'Failed' : 'Stopped',
  );
  const name = $derived(item.description ?? item.title ?? item.subagent_type ?? 'Subagent');
  const elapsed = $derived.by(() => {
    if (!item.started_at) return null;
    const start = Date.parse(item.started_at);
    const end = running ? now() : Date.parse(item.completed_at ?? item.updated_at);
    if (!Number.isFinite(start) || !Number.isFinite(end)) return null;
    const s = Math.max(0, Math.floor((end - start) / 1000));
    return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${s % 60}s`;
  });
  const childWorkCount = $derived(
    activity.filter((i) => i.type !== 'assistant_message' && i.type !== 'reasoning').length,
  );
  const stepCount = $derived(Math.max(item.tool_uses ?? 0, childWorkCount));
  const lastStep = $derived.by(() => {
    if (!running) return null;
    const last = activity.findLast((i) => i.type !== 'assistant_message');
    return item.last_tool ?? (last ? workLabel(last) : null);
  });
  const steps = $derived(stepCount > 0 ? plural(stepCount, 'step') : null);
  const detailLoading = $derived(Boolean(sessionId && runtimeViews.loadingItem[`${sessionId}:${item.id}`]));
  const itemDetailError = $derived(sessionId ? (runtimeViews.itemError[`${sessionId}:${item.id}`] ?? null) : null);
  const tone = $derived<'live' | 'done' | 'failed' | 'off' | 'ask'>(item.status === 'waiting' ? 'ask' : running ? 'live' : item.status === 'completed' ? 'done' : item.status === 'failed' ? 'failed' : 'off');
  const sub = $derived(item.subagent_type && item.subagent_type !== name ? item.subagent_type : null);
  const canStop = $derived(Boolean(running && bgTask && sessionId && !readOnly?.() && !bgTask.stopping && !taskStops.unsupported));
  const canInspect = $derived(Boolean(sessionId && !readOnly?.() && runtimeThreads.get(sessionId)));
  function openPane(): void {
    if (!sessionId) return;
    threadsChrome.selectSubagentTask(sessionId, item.id, name);
    threads.setInspectorTab('subagent');
  }
  /** One line: the live step, else the error or the answer's first line. */
  const result = $derived(
    running
      ? [steps, lastStep ? `last: ${lastStep}` : null].filter(Boolean).join(' · ') || null
      : (item.error ?? item.output)?.trim().split('\n').find((l) => l.trim())?.trim() ?? steps,
  );
</script>

<div class="sa" class:failed={item.status === 'failed'} data-testid="runtime-subagent-{item.id}" data-status={item.status}>
  <RuntimeAgentRow
    {provider}
    {name}
    {sub}
    {tone}
    status={statusText}
    {elapsed}
    {result}
    expanded={open}
    ontoggle={() => (disclosure.open = !open)}
    onstop={canStop && bgTask ? () => void taskStops.stop(sessionId, bgTask.id) : undefined}
    onopen={canInspect ? openPane : undefined}
  />
  {#if open}
    <div class="sa-body">
      {#if detailLoading || (itemDetailError && sessionId)}
        <LoadState
          variant="compact"
          what="subagent details"
          loading={detailLoading}
          error={itemDetailError}
          empty
          rows={1}
          onretry={sessionId ? () => void runtimeViews.ensureItemDetail(sessionId, item.id, { force: true }) : undefined}
        />
      {/if}
      {#if item.prompt}
        <p class="sa-label">Task</p>
        <p class="sa-prompt" dir="auto">{item.prompt}</p>
      {/if}
      {#if swarm && sessionId}
        <RuntimeSwarmWork {sessionId} member={item.description ?? name} live={running} />
      {:else if activity.length > 0}
        <p class="sa-label">Activity ({activity.length})</p>
        <div class="sa-activity">
          {#each activity as a (a.id)}
            {#if a.type === 'assistant_message'}
              <div class="sa-text" dir="auto"><Markdown md={a.text} /></div>
            {:else}
              <RuntimeWorkRow {sessionId} item={a} output={runtimeViews.liveOutput.get(sessionId)?.[a.id] ?? output[a.id]} />
            {/if}
          {/each}
        </div>
      {:else if running}
        <p class="sa-meta">Working…</p>
      {/if}
      {#if item.error}
        <p class="sa-error" dir="auto">{item.error}</p>
      {:else if item.output}
        <div class="sa-label-row">
          <p class="sa-label">Result</p>
          <button
            type="button"
            class="icon-btn sa-copy"
            aria-label="Copy subagent result"
            title="Copy result"
            onclick={() => void copyWithToast(item.output ?? '', 'Copied subagent result')}
          >
            <Icon name="copy" size={12} />
          </button>
        </div>
        <div class="sa-text" dir="auto"><Markdown md={item.output} /></div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .sa {
    display: flex;
    flex-direction: column;
    min-width: 0;
    margin-block: 2px;
  }
  .sa-meta {
    margin: 0;
    padding-block: 0 6px;
    padding-inline: 32px 10px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .sa-body {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block: 2px 8px;
    padding-inline: 32px 10px;
    min-width: 0;
  }
  .sa-label-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    margin-block-start: 4px;
  }
  .sa-label-row .sa-label {
    margin: 0;
  }
  .sa-copy {
    opacity: 0.7;
  }
  .sa-copy:hover {
    opacity: 1;
  }
  .sa-label {
    margin: 4px 0 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .sa-prompt {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .sa-activity {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .sa-text {
    min-width: 0;
    color: var(--text);
    font-size: var(--fs-s);
  }
  .sa-error {
    margin: 0;
    color: var(--danger);
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
</style>
