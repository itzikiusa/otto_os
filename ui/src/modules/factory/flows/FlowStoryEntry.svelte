<script module lang="ts">
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { loadRuntimeThreadView } from '../../../lib/runtimeThreadPort';
  const ThreadView = lazyComponent(loadRuntimeThreadView);
</script>

<script lang="ts">
  // One agent's thread in the run's history: who, for what, how it went, and
  // — open — the thread itself through the Threads embed (its timeline and its
  // own composer, open even while a flow turn runs there: the engine asks for
  // the report again after a person's message). A worker starting or finishing
  // must never move the reader or open six composers at once.
  // Closed, nothing of the conversation is mounted or loaded.
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { agentTitle } from '../../../lib/components/run/runFormat';
  import { plural } from '../../../lib/plural';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import FlowThreadLink from './FlowThreadLink.svelte';
  import { agentMeta, agentRole, compactNumber, durationLabel, runIsLive, taskMeta } from './flowModel';
  import { harnessLabel, modelLabel } from './flowProviders';
  import { storyComposer, type StoryEntry } from './flowStory';

  let { entry, snap, adopts }: { entry: StoryEntry; snap: FlowRunSnapshot; adopts: boolean } = $props();
  const first = $derived(entry.turns[0]);
  const last = $derived(entry.turns[entry.turns.length - 1]);
  const task = $derived(first.task_id ? snap.tasks.find((t) => t.id === first.task_id) : undefined);
  const job = agentTitle;
  const subject = $derived(task?.title ?? first.lens ?? job(first.label));
  /** What a closed entry says it came to, from the snapshot (its reply lives in the thread). */
  const gist = $derived.by(() => {
    if (last.status === 'failed' || last.status === 'stalled' || last.status === 'cancelled') return last.activity;
    if (first.role === 'lens_reviewer') {
      const score = snap.run.review_scores?.find((s) => s.round === entry.round && s.lens === first.lens);
      const found = snap.findings.filter((f) => f.reviewer_session_id && f.reviewer_session_id === entry.sessionId).length;
      return [score?.score != null && `Score ${score.score.toFixed(1)}${score.note ? ` — ${score.note}` : ''}`, entry.sessionId && plural(found, 'finding')].filter(Boolean).join(' · ');
    }
    if (first.role === 'task_reviewer') return task?.review_notes ?? '';
    if (task && (first.role === 'implementer' || first.role === 'fixer')) return `Task: ${taskMeta(task.status).label}`;
    return entry.live ? last.activity : '';
  });
  const note = $derived(storyComposer(entry));
  const rule = $derived(
    note ?? (adopts
      ? 'The run failed here. Continue takes this thread’s reply after the failure as the step’s result, if it is the JSON report.'
      : runIsLive(snap.run.status) ? 'Your message starts a normal turn in this thread; the run does not read it.' : null),
  );
  let open = $state(false);
  let gone = $state(false);
  const uid = $props.id();
</script>

<li class="fse" class:open data-testid="flow-story-entry-{first.id}" data-live={entry.live}>
  <div class="fse-row">
    <button type="button" class="fse-toggle" aria-expanded={open} aria-controls={open ? uid + '-body' : undefined} data-testid="flow-story-toggle-{first.id}" onclick={() => (open = !open)}>
      <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
      <strong class="fse-role">{agentRole(first)}</strong>
      <span class="fse-subject ellipsis" dir="auto" title={subject}>{subject}</span>
    </button>
    <FlowBadge meta={agentMeta(last.status)} />
    <FlowThreadLink sessionId={entry.sessionId} testid="flow-story-open-{first.id}" />
  </div>
  <p class="fse-meta">
    <span>{harnessLabel(first.provider)}{first.model ? ` · ${modelLabel(first.provider, first.model)}` : ''}</span>
    <span>{durationLabel(entry.activeSecs)}</span>
    {#if entry.tokens}<span>{compactNumber(entry.tokens)} tokens</span>{/if}
    {#if entry.turns.length > 1}<span>{plural(entry.turns.length, 'flow turn')}</span>{/if}
  </p>
  {#if !open && gist}<p class="fse-gist" dir="auto" data-testid="flow-story-gist-{first.id}">{gist}</p>{/if}
  {#if open}
    <div class="fse-body" id="{uid}-body">
      {#if entry.turns.length > 1}
        <ol class="fse-turns">
          {#each entry.turns as a (a.id)}<li>{job(a.label)} · {agentMeta(a.status).label} · {durationLabel(a.active_secs)}</li>{/each}
        </ol>
      {/if}
      {#if rule}<p class="fse-rule" data-testid="flow-story-rule-{first.id}"><Icon name="info" size={12} />{rule}</p>{/if}
      {#if gone}
        <p class="fse-rule">This thread is no longer kept.</p>
      {:else if entry.sessionId}
        <div class="fse-thread" data-testid="flow-story-thread-{first.id}">
          <LazyMount lazy={ThreadView} what="the thread" props={{ sessionId: entry.sessionId, workspaceId: snap.run.workspace_id, compact: true, hideEmbedBarWhenUnlinked: true, onunavailable: () => (gone = true) }} />
        </div>
      {/if}
    </div>
  {/if}
</li>

<style>
  .fse {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .fse[data-live='true'] {
    border-color: var(--accent-line);
  }
  .fse-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
  }
  .fse-toggle {
    flex: 1 1 0;
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    padding: 2px 0;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .fse-toggle:focus-visible {
    outline: 2px solid var(--accent-line);
    outline-offset: 2px;
    border-radius: var(--radius-s);
  }
  .fse-role {
    flex: none;
  }
  .fse-subject {
    flex: 1 1 0;
    min-inline-size: 0;
    color: var(--text-dim);
  }
  .fse-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 8px;
    margin: 0;
    padding-inline-start: 18px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .fse-gist {
    margin: 0;
    padding-inline-start: 18px;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    overflow-wrap: anywhere;
  }
  .fse-body {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block: 4px;
  }
  .fse-turns {
    margin: 0;
    padding-inline-start: 36px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fse-rule {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fse-thread {
    display: flex;
    flex-direction: column;
    block-size: min(70dvh, 640px);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  @media (pointer: coarse) {
    .fse-toggle {
      min-block-size: var(--hit-min);
    }
  }
</style>
