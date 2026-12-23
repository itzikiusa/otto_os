<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import type { FlowRunSnapshot, ThreadFlowTask } from '../../../lib/api/types';
  import { plural } from '../../../lib/plural';
  import { linkedChecks, liveTurns, turnTask, turnSubject, type GraphTarget } from './factoryModel';
  import { agentMeta, checkMeta, taskMeta, type MonitorTab } from './flowModel';
  import FlowStagePath from './FlowStagePath.svelte';
  import FlowSharedChecks from './FlowSharedChecks.svelte';
  import FlowTimeline from './FlowTimeline.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import FlowThreadLink from './FlowThreadLink.svelte';

  let { snap, monitor, target }: { snap: FlowRunSnapshot; monitor: (tab: MonitorTab) => void; target: GraphTarget | null } = $props();
  let filter = $state('all');
  let timeline = $state(untrack(() => target?.kind === 'timeline'));
  let search = $state('');
  let selected = $state(untrack(() => target?.kind === 'task' ? target.id : ''));
  let list = $state<HTMLElement>();
  function revealNode() {
    const item = list?.querySelector<HTMLElement>('[aria-pressed=true]');
    if (list && item) list.scrollTop = item.offsetTop - (list.clientHeight - item.offsetHeight) / 2;
  }
  async function selectPeer(id: string) {
    search = '';
    filter = 'all';
    selected = id;
    await tick();
    revealNode();
    list?.querySelector<HTMLElement>('[aria-pressed=true]')?.focus({ preventScroll: true });
  }
  async function revealBranch(id: string, check?: string) {
    await selectPeer(id);
    const node = check ? document.getElementById(uid + '-check-' + check) as HTMLDetailsElement | null : null;
    if (node) node.open = true;
    const destination = node?.querySelector('summary') ?? document.getElementById(uid)?.querySelector<HTMLElement>('.focus');
    destination?.scrollIntoView({ block: 'nearest' });
    destination?.focus({ preventScroll: true });
  }
  onMount(revealNode);
  const active = $derived(liveTurns(snap));
  const links = $derived(linkedChecks(snap));
  const match = (t: ThreadFlowTask) => {
    if (filter === 'active') return t.status === 'in_progress' || t.status === 'in_review';
    if (filter === 'waiting') return ['needs_input', 'ready_for_review', 'needs_fixes'].includes(t.status);
    return filter === 'all' || t.status === filter;
  };
  const tasks = $derived.by(() => {
    const term = search.trim().toLowerCase();
    return snap.tasks.filter((t) => match(t) && (!term || [t.title, t.group, ...t.owned_files, ...(links.get(t.id) ?? []).map((c) => c.title)]
      .some((v) => v?.toLowerCase().includes(term))));
  });
  const task = $derived(tasks.find((t) => t.id === selected)
    ?? tasks.find((t) => t.status === 'in_progress' || t.status === 'in_review') ?? tasks[0]);
  const checks = $derived(task ? links.get(task.id) ?? [] : []);
  const turn = $derived(task ? active.find((a) => turnTask(a, snap.tasks)?.id === task.id) : null);
  const current = $derived(snap.steps.find((s) => s.id === snap.run.current_step_id));
  const standalone = $derived((snap.checks ?? []).filter((c) => !c.task_ids.length));
  const uid = $props.id();
  // Pin the first selection so a newly active task cannot steal it.
  $effect(() => {
    if (task && !selected) selected = task.id;
  });
</script>

<div class="graph" data-testid="factory-map">
  <div class="mode">
    <h3>{timeline ? 'Worker timeline' : 'Stages'}</h3>
    <button type="button" class="btn small" data-testid="factory-switch-map" onclick={async () => {
      timeline = !timeline;
      await tick();
      if (!timeline) revealNode();
    }}>{timeline ? 'Show task graph' : 'Show timeline'}</button>
  </div>
  {#if timeline}
    <FlowTimeline {snap} />
  {:else}
    <FlowStagePath {snap} initial={target?.kind === 'step' ? target.id : undefined} />
    {#if snap.tasks.length}
      <FlowSharedChecks tasks={snap.tasks} checks={snap.checks ?? []} selected={task?.id ?? ''} reveal={revealBranch} expanded={!target} />
      <div class="tools">
        <h3>Tasks and checks</h3>
        <input class="input search" type="search" dir="auto" placeholder="Task, file or check" aria-label="Find a task, file or check" bind:value={search} />
        <select class="input picker" aria-label="Filter tasks by status" bind:value={filter}>
          <option value="all">All tasks</option>
          <option value="active">Working</option>
          <option value="waiting">Waiting or fixing</option>
          <option value="pending">Queued</option>
          <option value="done">Done</option>
          <option value="skipped">Skipped</option>
        </select>
      </div>
      {#if task}
        {@const picked = task}
        <div class="branches">
          <div class="list">
            <div class="label">{plural(tasks.length, 'task')}</div>
            <div class="scroll" bind:this={list}>
              {#each tasks as t (t.id)}
                <button type="button" class="node" data-testid="factory-node-{t.id}" aria-pressed={task.id === t.id} aria-controls={uid} onclick={() => selected = t.id}>
                  <strong dir="auto">{t.title}</strong>
                  <span class:current={t.status === 'in_progress' || t.status === 'in_review'} class:done={t.status === 'done'}>{taskMeta(t.status).label} · {plural(links.get(t.id)?.length ?? 0, 'check')}</span>
                </button>
              {/each}
            </div>
          </div>
          <div class="edges" id={uid} data-testid="factory-edges">
            <div class="focus" tabindex="-1" data-graph-focus={target?.kind === 'task' ? true : undefined}>
              <strong dir="auto">{task.title}</strong>
              {#if task.description}<p dir="auto">{task.description}</p>{/if}
              {#if task.owned_files.length}<code dir="ltr">{task.owned_files.join(', ')}</code>{/if}
              {#if turn || task.assigned_session_id}
                <div class="worker">
                  {#if turn}<FlowBadge meta={agentMeta(turn.status)} />{/if}
                  <FlowThreadLink sessionId={turn?.session_id ?? task.assigned_session_id} />
                </div>
              {/if}
            </div>
            {#key picked.id}
              <ol class="links" aria-label="Linked verification">
                {#each checks as c (c.id)}
                  <li class:passed={c.status === 'passed'} class:failed={c.status === 'failed' || c.status === 'needs_decision'}>
                    <details id="{uid}-check-{c.id}">
                      <summary>
                        <strong dir="auto">{c.title}</strong>
                        <span>{checkMeta(c.status).label}{c.task_ids.length > 1 ? ' · Shared by ' + c.task_ids.length + ' tasks' : ''}</span>
                      </summary>
                      {#if c.command}<code dir="ltr">{c.command}</code>{/if}
                      {#if c.expect}<p dir="auto">{c.expect}</p>{/if}
                      {#if c.task_ids.length > 1}
                        <div class="peers">
                          Also checks
                          {#each snap.tasks.filter((other) => other.id !== picked.id && c.task_ids.includes(other.id)) as other (other.id)}
                            <button class="peer" type="button" onclick={() => selectPeer(other.id)} data-testid="factory-peer-{other.id}">{other.title}</button>
                          {/each}
                        </div>
                      {/if}
                      {#each c.evidence as e}
                        <p dir="auto">{e.round ? 'Integrated · ' + e.round : 'In isolation'} · {e.summary}</p>
                      {:else}
                        <p>Waiting for evidence.</p>
                      {/each}
                    </details>
                  </li>
                {:else}
                  <li>No check linked to this task.</li>
                {/each}
              </ol>
            {/key}
            <button type="button" class="btn small" onclick={() => monitor('checklist')}>Open checklist</button>
          </div>
        </div>
      {:else}
        <p>No matching tasks. <button type="button" class="btn small" onclick={() => { search = ''; filter = 'all'; }}>Clear filters</button></p>
      {/if}
    {:else}
      <h3>{current?.title ?? 'Work'} · {plural(active.length, 'live turn')}</h3>
      <ol class="links" aria-label="Stage workers">
        {#each active as a (a.id)}
          <li><strong dir="auto">{turnSubject(a, snap.tasks)}</strong> · {agentMeta(a.status).label}
            <FlowThreadLink sessionId={a.session_id} />
          </li>
        {:else}
          <li>This run has no tasks or live workers yet.</li>
        {/each}
      </ol>
    {/if}
    {#if standalone.length}
      <details>
        <summary>{plural(standalone.length, 'check')} without a task link</summary>
        {#each standalone as c (c.id)}<p>{checkMeta(c.status).label} · {c.title}</p>{/each}
      </details>
    {/if}
  {/if}
</div>

<style>
  .graph { font-size: var(--fs-s); overflow-wrap: anywhere; }
  .mode { display: flex; align-items: center; gap: 8px; justify-content: space-between; }
  h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; }
  p { margin: 6px 0; white-space: pre-wrap; color: var(--text-dim); }
  summary { cursor: pointer; scroll-margin-block: 48px 80px; }
  ol { margin: 0; list-style: none; padding: 0; }
  .links li, .focus, .node { position: relative; padding: 10px; border: 1px solid var(--border); background: var(--surface); border-radius: var(--radius-m); }
  .focus { border-color: var(--accent-line); background: var(--accent-soft); scroll-margin-block-start: 44px; }
  .peers { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin-block: 6px; }
  .peer { font: inherit; background: none; border: 0; color: var(--accent-text); cursor: pointer; text-align: start; }
  .peer:hover { text-decoration: underline; }
  .node span, summary span, .label { display: block; color: var(--text-dim); font-size: var(--fs-xs); font-weight: 400; margin-block-start: 4px; }
  .tools, .worker { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .tools { margin-block: 10px; }
  .worker { margin-block-start: 8px; }
  .search { inline-size: 180px; max-inline-size: 100%; margin-inline-start: auto; }
  .picker { inline-size: auto; max-inline-size: 100%; }
  .branches { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1.45fr); gap: 20px; margin-block: 12px; align-items: start; }
  .scroll { position: relative; max-block-size: min(510px, 52dvh); overflow-y: auto; padding: 4px; overscroll-behavior: contain; }
  .node .current { color: var(--accent-text); }
  .node .done, .passed summary span { color: var(--success); }
  .failed summary span { color: var(--warning); }
  .node { display: block; inline-size: 100%; color: var(--text); text-align: start; font: inherit; cursor: pointer; }
  .node + .node { margin-block-start: 6px; }
  .node:hover { background: var(--hover); }
  .node[aria-pressed=true] { border-color: var(--accent-solid); background: var(--accent-soft); }
  .links { padding-inline-start: 24px; margin-block-end: 12px; }
  .links li { margin-block-start: 10px; }
  .links li::before { content: ''; position: absolute; inset-inline-start: -14px; inset-block-start: -12px; inline-size: 12px; block-size: calc(100% + 12px); border-inline-start: 2px solid var(--accent-line); }
  .links li:last-child::before { block-size: 32px; }
  .links li::after { content: ''; position: absolute; inset-inline-start: -14px; inset-block-start: 20px; inline-size: 14px; border-block-start: 2px solid var(--accent-line); }
  code { font-size: var(--fs-xs); overflow-wrap: anywhere; }
  strong { font-weight: 500; }
  @container factory (max-width: 560px) {
    .branches { grid-template-columns: minmax(0, 1fr); gap: 8px; }
    .scroll { max-block-size: min(200px, 24dvh); }
    .tools h3 { flex-basis: 100%; }
    .search { margin-inline-start: 0; flex: 1; min-inline-size: 128px; }
  }
  @media (pointer: coarse) { summary { min-block-size: var(--hit-min); } }
</style>
