<script lang="ts">
  import { backgroundTasks } from './backgroundTasks';
  import { untrack } from 'svelte';
  import type { TurnItem } from '../../../lib/api/types';
  import { copyWithToast } from '../../../lib/clipboard';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { plural } from '../../../lib/plural';
  import { now } from '../../../lib/stores/now.svelte';
  import Markdown from '../../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import { agentTasks, taskElapsed, type AgentTaskStatus } from './agentTasks';
  import { evaluateDelegatedFileScope, resolveDelegatedFileScope } from './delegationScope';
  import { SWARM_ROW, withSwarm } from './swarmTasks';
  import { swarmRoster } from './swarmRoster.svelte';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import RuntimeTaskStop from './RuntimeTaskStop.svelte';
  import RuntimeSwarmWork from './RuntimeSwarmWork.svelte';
  import RuntimeWorkRow from './RuntimeWorkRow.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import { subagentChildren, workLabel } from './timeline';

  interface Props {
    sessionId: string;
    itemId: string;
    title: string;
  }
  let { sessionId, itemId, title }: Props = $props();

  type TaskItem = Extract<TurnItem, { type: 'subagent' | 'dynamic_tool' | 'system_notice' }>;
  const proj = $derived(runtimeViews.projections[sessionId] ?? null);
  const items = $derived(proj?.items ?? []);
  const background = $derived(backgroundTasks(proj, runtimeThreads.get(sessionId)));
  const output = $derived(proj?.output ?? {});
  const boardMember = $derived(itemId.startsWith(SWARM_ROW) ? itemId.slice(SWARM_ROW.length) : null);
  // A resumed thread may get a real card while its board-only pane is open.
  const selectedItem = $derived(boardMember ? items.findLast((it) =>
    it.type === 'subagent' && it.tool_name === 'swarm' && it.description === boardMember,
  )?.id ?? itemId : itemId);
  const task = $derived.by(() => {
    const base = agentTasks(items, background, { output });
    const tasks = boardMember ? withSwarm(base, swarmRoster(sessionId), items) : base;
    const matches = (row: { id: string; itemId: string | null }) => row.itemId === selectedItem || row.id === selectedItem;
    return tasks.running.find(matches) ?? tasks.finished.find(matches) ?? null;
  });
  const item = $derived(items.findLast((it): it is TaskItem =>
    (it.id === selectedItem || it.id === task?.itemId ||
      (it.type === 'system_notice' && it.task_settlement?.task_id === itemId)) &&
    (it.type === 'subagent' || it.type === 'dynamic_tool' || it.type === 'system_notice'),
  ) ?? null);
  const subagent = $derived(item?.type === 'subagent' ? item : null);
  const tool = $derived(item?.type === 'dynamic_tool' ? item : null);
  const notice = $derived(item?.type === 'system_notice' ? item : null);
  const activity = $derived(subagentChildren(items).get(item?.id ?? itemId) ?? []);
  const name = $derived(subagent?.description ?? notice?.task_settlement?.label ?? task?.label ?? item?.title ?? title);
  const sub = $derived(subagent?.subagent_type ?? task?.sublabel ?? tool?.tool_name ?? null);
  const swarm = $derived(boardMember ?? (subagent?.tool_name === 'swarm' ? subagent.description ?? name : null));
  const status = $derived.by((): AgentTaskStatus | null => {
    if (task) return task.status;
    const state = notice?.task_settlement?.status ?? item?.status;
    if (state === 'pending') return 'queued';
    if (state === 'waiting') return 'needs-you';
    if (state === 'completed' || state === 'finished') return 'done';
    if (state === 'failed') return 'failed';
    if (state === 'stopped' || state === 'cancelled' || state === 'interrupted') return 'stopped';
    return item || swarm ? 'running' : null;
  });
  const running = $derived(status === 'running' || status === 'needs-you');
  const statusText: Record<AgentTaskStatus, string> = {
    queued: 'Queued', running: 'Working', 'needs-you': 'Needs you', done: 'Done', failed: 'Failed', stopped: 'Stopped',
  };
  const elapsed = $derived(task ? taskElapsed(task, running ? now() : Date.now()) : null);
  const childWorkCount = $derived(
    activity.filter((a) => a.type !== 'assistant_message' && a.type !== 'reasoning').length,
  );
  const useCount = $derived(Math.max(subagent?.tool_uses ?? task?.toolUses ?? 0, childWorkCount));
  const steps = $derived(useCount > 0 ? plural(useCount, 'step') : null);
  const lastStep = $derived.by(() => {
    if (!running) return null;
    const last = activity.findLast((a) => a.type !== 'assistant_message');
    return subagent?.last_tool ?? (last ? workLabel(last) : null) ?? task?.stepSummary ?? null;
  });
  const prompt = $derived(subagent?.prompt ?? task?.prompt ?? (typeof tool?.input === 'string' ? tool.input : null));
  const input = $derived(!prompt && tool?.input != null ? JSON.stringify(tool.input, null, 2) : null);
  const sessionObj = $derived(runtimeThreads.get(sessionId));
  const delegationScope = $derived.by(() => {
    const rawInput = (tool?.input && typeof tool.input === 'object' ? tool.input : null) as Record<string, unknown> | null;
    const meta = (sessionObj?.meta ?? null) as Record<string, unknown> | null;
    const toList = (v: unknown): string[] => Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
    return resolveDelegatedFileScope({
      taskId: item?.id ?? itemId,
      threadId: sessionId,
      label: name,
      explicitWritableFiles: [...toList(rawInput?.writable_files ?? rawInput?.allowed_files), ...toList(meta?.writable_files ?? meta?.allowed_files)],
      explicitReadOnlyFiles: [...toList(rawInput?.read_only_files ?? rawInput?.readonly_files), ...toList(meta?.read_only_files ?? meta?.readonly_files)],
      prompt,
      cwd: sessionObj?.cwd ?? null,
    });
  });
  const scopeAudit = $derived.by(() => {
    const touched = activity
      .filter((a): a is Extract<TurnItem, { type: 'file_change' }> => a.type === 'file_change' && !!a.file_name)
      .map((a) => ({ threadId: sessionId, path: a.file_name }));
    return evaluateDelegatedFileScope(delegationScope, touched, { cwd: sessionObj?.cwd ?? null });
  });
  const result = $derived(runtimeViews.liveOutput.get(sessionId)?.[selectedItem] || output[selectedItem] || (subagent?.output ?? tool?.output ?? task?.output ?? notice?.message ?? null));
  const error = $derived(subagent?.error ?? tool?.error ?? task?.error ?? null);
  const hydrateId = $derived(item?.id ?? task?.itemId ?? (!swarm && !task ? itemId : null));
  const detailKey = $derived(hydrateId ? `${sessionId}:${hydrateId}` : '');
  const detailLoading = $derived(Boolean(runtimeViews.loadingItem[detailKey]));
  const detailError = $derived(runtimeViews.itemError[detailKey] ?? runtimeViews.loadError[sessionId] ?? null);

  $effect(() => {
    const id = sessionId;
    return untrack(() => runtimeViews.open(id));
  });

  let attemptedKey = '';
  $effect(() => {
    const id = sessionId;
    const target = hydrateId;
    const version = `${detailKey}:${item?.updated_at ?? 'missing'}`;
    if (!proj || !target || version === attemptedKey) return;
    if (!item || item.detail_omitted || (!running && !prompt && !result && !error)) {
      attemptedKey = version;
      untrack(() => void runtimeViews.ensureItemDetail(id, target, { force: true }));
    }
  });

  function retry(): void {
    if (!proj) runtimeViews.retry(sessionId);
    else if (hydrateId) void runtimeViews.ensureItemDetail(sessionId, hydrateId, { force: true });
  }
</script>

<div class="stp" data-testid="runtime-subagent-task-pane" data-item={itemId}>
  <header class="stp-head">
    <Icon name="assistant" size={14} />
    <strong class="stp-name ellipsis" dir="auto" title={name}>{name}</strong>
    {#if sub && sub !== name}<span class="stp-sub ellipsis">{sub}</span>{/if}
    {#if status}
      <span class="stp-status" data-tone={running ? 'live' : status}>
        {#if running}<span class="spinner" aria-hidden="true"></span>{/if}
        {statusText[status]}{#if elapsed} · {elapsed}{/if}{#if steps} · {steps}{/if}
      </span>
    {/if}
    {#if running && task}<RuntimeTaskStop part="button" {sessionId} {task} />{/if}
  </header>

  <div class="stp-body">
    {#if (!proj && !swarm) || detailLoading || detailError}
      <LoadState variant="compact" what="subagent details" loading={detailLoading || !proj} error={detailError} empty rows={1} onretry={retry} />
    {/if}
    {#if task}<RuntimeTaskStop part="note" {sessionId} {task} />{/if}
    {#if prompt}
      <p class="stp-label">Task</p>
      <p class="stp-prompt" dir="auto">{prompt}</p>
    {/if}
    {#if delegationScope.restricted || scopeAudit.touchedFiles.length > 0}
      <section class="stp-scope" aria-label="Delegated file scope" data-testid="delegation-scope-card">
        <div class="stp-label-row">
          <p class="stp-label">File scope</p>
          <span class="stp-scope-badge" class:violation={!scopeAudit.compliant} data-testid="delegation-scope-badge">
            {scopeAudit.badgeText}
          </span>
        </div>
        {#if delegationScope.writableFiles.length > 0}
          <div class="stp-scope-group" data-testid="delegation-writable-files">
            <span class="stp-scope-k">Writable ({delegationScope.writableFiles.length})</span>
            <ul class="stp-scope-list">
              {#each delegationScope.writableFiles as fp (fp)}<li class="stp-file" dir="ltr">{fp}</li>{/each}
            </ul>
          </div>
        {/if}
        {#if delegationScope.readOnlyFiles.length > 0}
          <div class="stp-scope-group" data-testid="delegation-readonly-files">
            <span class="stp-scope-k">Read-only ({delegationScope.readOnlyFiles.length})</span>
            <ul class="stp-scope-list">
              {#each delegationScope.readOnlyFiles as fp (fp)}
                <li class="stp-file readonly" class:violation={scopeAudit.readOnlyViolations.includes(fp)} dir="ltr">{fp}</li>
              {/each}
            </ul>
          </div>
        {/if}
      </section>
    {/if}
    {#if input}
      <p class="stp-label">Input</p>
      <pre class="stp-prompt" dir="ltr">{input}</pre>
    {/if}
    {#if swarm}<RuntimeSwarmWork {sessionId} member={swarm} live={running} />{/if}
    {#if activity.length}
      <p class="stp-label">Activity ({activity.length})</p>
      <div class="stp-activity">
        {#each activity as a (a.id)}
          {#if a.type === 'assistant_message'}
            <div class="stp-text" dir="auto"><Markdown md={a.text} streaming={a.streaming} /></div>
          {:else}
            <RuntimeWorkRow {sessionId} item={a} output={runtimeViews.liveOutput.get(sessionId)?.[a.id] ?? output[a.id]} />
          {/if}
        {/each}
      </div>
    {/if}
    {#if running && lastStep && !activity.length}
      <p class="stp-meta" dir="auto">Working · {lastStep}</p>
    {/if}
    {#if result}
      {@const reply = result}
      <div class="stp-label-row">
        <p class="stp-label">Result</p>
        <button type="button" class="icon-btn" aria-label="Copy subagent result" title="Copy result" onclick={() => void copyWithToast(reply, 'subagent result')}>
          <Icon name="copy" size={12} />
        </button>
      </div>
      <div class="stp-text" dir="auto"><Markdown md={result} /></div>
    {/if}
    {#if error}<p class="stp-error" dir="auto">{error}</p>{/if}
    {#if !activity.length && !swarm && !result && !error && !detailLoading && !detailError && proj && !(running && lastStep)}
      <p class="stp-meta">{running ? 'Working…' : item ? 'No activity or result was recorded.' : 'This subagent’s details are unavailable.'}</p>
    {/if}
  </div>
</div>

<style>
  .stp {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
  }
  .stp-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 8px 12px;
    border-block-end: 1px solid var(--border);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .stp-name {
    min-inline-size: 0;
    font-weight: 600;
  }
  .stp-sub {
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .stp-status {
    margin-inline-start: auto;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    --spinner-size: 11px;
  }
  .stp-status[data-tone='live'] { color: var(--accent-text); }
  .stp-status[data-tone='done'] { color: var(--success); }
  .stp-status[data-tone='failed'] { color: var(--danger); }
  .stp-body {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    padding: 10px 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .stp-label-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .stp-label {
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .stp-prompt {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .stp-activity {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .stp-text {
    font-size: var(--fs-s);
  }
  .stp-meta {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .stp-scope { display: flex; flex-direction: column; gap: 6px; padding: 8px 10px; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); }
  .stp-scope-badge { font-size: var(--fs-xs); padding: 2px 6px; border-radius: 999px; background: var(--success-soft); color: var(--success); }
  .stp-scope-badge.violation { background: var(--danger-soft); color: var(--danger); }
  .stp-scope-group { display: flex; flex-direction: column; gap: 4px; }
  .stp-scope-k { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .stp-scope-list { list-style: none; margin: 0; padding: 0; display: flex; flex-wrap: wrap; gap: 4px; }
  .stp-file { font-family: var(--font-mono); font-size: var(--fs-xs); padding: 1px 6px; border-radius: var(--radius-s); background: var(--surface); border: 1px solid var(--border); color: var(--text); }
  .stp-file.readonly { color: var(--text-dim); border-style: dashed; }
  .stp-file.violation { border-color: var(--danger); background: var(--danger-soft); color: var(--danger); }
  .stp-error {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
</style>
