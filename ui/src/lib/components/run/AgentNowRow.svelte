<script lang="ts">
  // One agent working on a run right now (shared run monitoring): its role,
  // provider · model and task; the live activity line; the last thing it said;
  // its time against the budget ("6m of 20m"); and, honestly, when it went
  // quiet or stalled. "Open thread" goes to its session.
  import StatusGlyph from '../StatusGlyph.svelte';
  import { harnessLabel } from '../../providerRegistry';
  import { agentIsLive, agentTime, agentTitle, agentWord, quietLabel, type RunAgent } from './runFormat';

  interface Props {
    agent: RunAgent;
    onopen?: (sessionId: string) => void;
  }
  let { agent, onopen }: Props = $props();
  const quiet = $derived(quietLabel(agent));
  const live = $derived(agentIsLive(agent));
  const glyph = $derived(agent.status === 'stalled' || agent.status === 'failed' ? 'failed' : agent.status === 'done' ? 'success' : agent.status === 'waiting' ? 'queued' : live ? 'running' : 'idle');
  const who = $derived([agent.provider && harnessLabel(agent.provider), agent.model].filter(Boolean).join(' · '));
</script>

<article class="agent-now" class:stalled={agent.status === 'stalled'} data-testid="agent-now-{agent.id}" data-status={agent.status}>
  <header class="an-head">
    <StatusGlyph status={glyph} size={14} />
    <span class="an-role" dir="auto">{agentTitle(agent.role)}</span>
    <span class="an-time" title="Working time{agent.budget_secs ? ' of its budget' : ''}">{agentTime(agent)}</span>
  </header>
  <div class="an-who ellipsis" dir="auto">{who}{agent.task_title ? ` · ${agent.task_title}` : ''}</div>
  {#if agent.activity}<div class="an-activity mono ellipsis" dir="ltr" title={agent.activity}>{agent.activity}</div>{/if}
  {#if agent.last_message}<p class="an-said" dir="auto">“{agent.last_message}”</p>{/if}
  <footer class="an-foot">
    <span class="an-state" class:warn={!!quiet}>{quiet ?? agentWord(agent)}</span>
    {#if agent.session_id && onopen}
      <button type="button" class="btn small ghost" onclick={() => onopen(agent.session_id!)}>Open thread</button>
    {/if}
  </footer>
</article>

<style>
  .agent-now {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-4) var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    min-inline-size: 0;
  }
  .agent-now.stalled {
    border-color: var(--warning);
  }
  .an-head {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
  }
  .an-role {
    flex: 1;
    font-weight: 600;
    font-size: var(--fs-m);
  }
  .an-time {
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .an-who {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .an-activity {
    font-size: var(--fs-s);
    color: var(--text);
  }
  .an-said {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .an-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
  }
  .an-state {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .an-state.warn {
    color: var(--warning);
  }
</style>
