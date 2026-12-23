<script lang="ts">
  // A run of tool activity inside one response, collapsed to ONE quiet line
  // that says what happened — "Ran 2 commands, edited retry.rs, read 3 files ·
  // 2 min 7 s" — with a status mark (spinner while the agent is still on it, ✓, or
  // "N failed"). Expanding lists the steps as a timeline of one-line rows
  // (ToolStep), subagent cards and plan snapshots. A group of exactly one call
  // renders that row directly. Thinking markers carry no text (the transcript
  // keeps only that it happened): in the timeline they are their own violet,
  // italic "Thought" rows, never confusable with a step or the answer.
  import { getContext, untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import ToolStep from './ToolStep.svelte';
  import SubagentCard from './SubagentCard.svelte';
  import TasksBlock from './TasksBlock.svelte';
  import ThinkingMarker from './ThinkingMarker.svelte';
  import { fmtDuration, providerName, stepSummary, type StepBlock } from './format';
  import { CONV_CTX, type ConvContext } from './context';
  import type { Block } from '../../../lib/api/types';

  interface Props {
    steps: StepBlock[];
    /** Response duration (only shown on the response's first group). */
    durationMs?: number | null;
    /** The agent is working on this response right now: starts expanded. */
    live?: boolean;
    /** The session is alive and this is its newest response: a call without a
     *  result is in progress (or waiting on you), not abandoned. */
    active?: boolean;
    /** The agent is stopped waiting for you on this response's open call. */
    waiting?: boolean;
    /** Search match reveal: open the group so the match becomes visible. */
    forceOpen?: boolean;
  }
  let { steps, durationMs = null, live = false, active = live, waiting = false, forceOpen = false }: Props = $props();
  const ctx = getContext<ConvContext | undefined>(CONV_CTX);
  const agentName = $derived(providerName(ctx?.provider));

  const visible = $derived(steps.filter((s) => s.kind !== 'thinking'));
  const richThoughts = $derived(steps.filter((s): s is Extract<Block, { kind: 'thinking' }> => s.kind === 'thinking' && !!s.text?.trim()));
  const calls = $derived(steps.filter((s) => s.kind === 'tool_call' || s.kind === 'subagent').length);
  const thinking = $derived(steps.reduce((n, s) => (s.kind === 'thinking' ? n + s.count : n), 0));
  const failed = $derived(steps.filter((s) => s.kind === 'tool_call' && s.result != null && !s.result.ok).length);
  const running = $derived(active && steps.some((s) => (s.kind === 'tool_call' && s.result == null) || (s.kind === 'subagent' && s.status === 'running')));
  const summary = $derived(stepSummary(steps));
  // One-liners (a single tool call) don't need the group header.
  const single = $derived(visible.length === 1 && visible[0].kind === 'tool_call');
  // Initial-open only: a live response starts expanded, the reader owns it after.
  let open = $state(untrack(() => live));
  const expanded = $derived(open || forceOpen);
  const STEP_WINDOW = 24;
  const STEP_PAGE = 50;
  let shownLimit = $state(STEP_WINDOW);
  const hiddenEarlier = $derived(forceOpen ? 0 : Math.max(0, steps.length - shownLimit));
  const displayedSteps = $derived(hiddenEarlier > 0 ? steps.slice(hiddenEarlier) : steps);
  const dur = $derived(fmtDuration(durationMs));
  const tip = $derived(
    [`${calls} ${calls === 1 ? 'step' : 'steps'}`, dur && `took ${dur}`, thinking && `thought ${thinking}×`].filter(Boolean).join(' · '),
  );
</script>

{#if single}
  <div class="steps single" data-steps={calls}>
    {#each richThoughts as th, ti (`th-${ti}`)}
      <ThinkingMarker count={th.count} text={th.text ?? null} {agentName} />
    {/each}
    <ToolStep block={visible[0] as Extract<Block, { kind: 'tool_call' }>} live={active} {waiting} />
  </div>
{:else if visible.length}
  <div class="steps" class:open={expanded} data-steps={calls} data-failed={failed || undefined}>
    <button class="steps-head" onclick={() => (open = !expanded)} aria-expanded={expanded} title={tip}>
      <span class="steps-mark" class:running class:wait={running && waiting} class:bad={!running && failed > 0} aria-hidden="true">
        {#if running && waiting}<Icon name="warning" size={12} />
        {:else if running}<span class="spinner" style:--spinner-size="10px" aria-hidden="true"></span>
        {:else if failed}<Icon name="warning" size={12} />
        {:else}<Icon name="check" size={12} />{/if}
      </span>
      <span class="steps-title">{summary}</span>
      {#if failed}<span class="steps-fail">{failed} failed</span>{/if}
      <span class="steps-meta">{dur ? `${dur} · ` : ''}{calls} {calls === 1 ? 'step' : 'steps'}</span>
      <span class="steps-caret" aria-hidden="true"><Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} /></span>
    </button>
    {#if expanded}
      <div class="steps-list">
        {#if hiddenEarlier > 0}
          <div class="steps-earlier">
            <button type="button" class="btn small ghost" onclick={() => (shownLimit += STEP_PAGE)}>
              Show {Math.min(STEP_PAGE, hiddenEarlier)} earlier {Math.min(STEP_PAGE, hiddenEarlier) === 1 ? 'step' : 'steps'} ({hiddenEarlier} hidden)
            </button>
            {#if hiddenEarlier > STEP_PAGE}
              <button type="button" class="btn small ghost" onclick={() => (shownLimit = steps.length)}>Show all</button>
            {/if}
          </div>
        {/if}
        {#each displayedSteps as s, i (s.kind === 'tool_call' ? s.id : s.kind === 'subagent' ? s.agent_id : `${s.kind}-${hiddenEarlier + i}`)}
          {#if s.kind === 'thinking'}
            {#if s.text?.trim()}
              <ThinkingMarker count={s.count} text={s.text} {agentName} />
            {:else}
              <div class="think-step" title="Reasoning — the text is not saved to the transcript">
                <span class="think-icon" aria-hidden="true"><Icon name="sparkle" size={12} /></span>
                <span>Thought{s.count > 1 ? ` ×${s.count}` : ''}</span>
              </div>
            {/if}
          {:else if s.kind === 'tool_call'}
            <ToolStep block={s} live={active} {waiting} />
          {:else if s.kind === 'subagent'}
            <SubagentCard agentId={s.agent_id} description={s.description} agentType={s.agent_type} status={s.status} />
          {:else if s.kind === 'tasks'}
            <TasksBlock tasks={s.tasks} />
          {/if}
        {/each}
      </div>
    {/if}
  </div>
{/if}

<style>
  .steps {
    margin: 2px 0;
    min-width: 0;
  }
  .steps-head {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 4px 8px;
    background: none;
    border: 0;
    border-radius: var(--radius-s);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
    text-align: start;
    min-width: 0;
  }
  .steps-head:hover {
    background: var(--hover);
    color: var(--text);
  }
  .steps-head:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .steps-mark {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 14px;
    flex-shrink: 0;
    color: var(--success);
  }
  .steps-mark.bad {
    color: var(--danger);
  }
  .steps-mark.wait {
    color: var(--warning);
  }
  .steps-title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
  }
  .steps-fail {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--danger);
    background: var(--danger-soft);
    border-radius: 999px;
    padding: 1px 6px;
  }
  .steps-meta {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    white-space: nowrap;
  }
  .steps-caret {
    display: inline-flex;
    flex-shrink: 0;
  }
  .think-step {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 2px 8px;
    font-size: var(--fs-s);
    font-style: italic;
    color: color-mix(in srgb, var(--cat-4) 70%, var(--text));
  }
  .think-icon {
    display: inline-flex;
  }
  /* The expanded steps hang off a hairline, like a timeline. */
  .steps-list {
    display: flex;
    flex-direction: column;
    margin-inline-start: 14px;
    padding-inline-start: 6px;
    border-inline-start: 1px solid var(--border);
    min-width: 0;
  }
  .steps-earlier {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 2px 4px 4px;
  }
  
  /* ≤360px: the step count / duration yield to the summary. */
  @container (max-width: 360px) {
    .steps-meta {
      display: none;
    }
  }
</style>
