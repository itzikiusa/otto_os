<script lang="ts">
  // Work handed between agents, as cards in the conversation: what was asked,
  // who asked whom, how it is going. The card opens the thread the work runs
  // in; Stop interrupts it there. The outcome is reported back into the chat of
  // the agent that handed it over.
  import { api } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { firstLine } from '../../lib/plainText';
  import { router } from '../../lib/router.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { PersonalAgent, PersonalAgentDelegation } from '../../lib/api/types';
  import { agentDoing } from './agentDoing.svelte';
  import { nextRunWords } from './agentHome';

  interface Props {
    agent: PersonalAgent;
    items: readonly PersonalAgentDelegation[];
    editable: boolean;
  }
  let { agent, items, editable }: Props = $props();

  const WORDS: Record<PersonalAgentDelegation['status'], string> = { running: 'Working', done: 'Done', failed: 'Failed', stopped: 'Stopped', interrupted: 'Interrupted' };
  const nameOf = (id: string, fallback: string): string => personalAgents.agent(id)?.name ?? fallback;

  function who(d: PersonalAgentDelegation): string {
    // Today goes without saying.
    const at = nextRunWords(d.created_at).replace(/^today /, '');
    return d.lead_agent_id === agent.id
      ? `Handed to ${nameOf(d.member_agent_id, d.member_name)}, ${at}`
      : `${nameOf(d.lead_agent_id, 'Another agent')} handed this over, ${at}`;
  }

  /** "Reading the build log, 2 min"; "Working, 2 min" until a step is seen. */
  function now(d: PersonalAgentDelegation): string {
    const age = rel(d.created_at, { compact: true, long: true });
    return [agentDoing.of(d.id) ?? WORDS.running, age !== 'now' && age].filter(Boolean).join(', ');
  }

  let stopping = $state<Record<string, boolean>>({});
  async function stop(d: PersonalAgentDelegation): Promise<void> {
    if (stopping[d.id]) return;
    stopping = { ...stopping, [d.id]: true };
    try {
      const name = nameOf(d.member_agent_id, d.member_name);
      if (!(await confirmer.ask(`Stop “${firstLine(d.task)}”? ${name} stops working on it. What it did so far stays in its thread.`, { title: 'Stop handed-over work', danger: true, confirmLabel: 'Stop', cancelLabel: 'Keep working' }))) return;
      await api.post(`/runtime-sessions/${encodeURIComponent(d.id)}/interrupt`, {});
      void personalAgents.loadDelegations(agent.id);
    } catch (e) {
      toasts.error('Couldn’t stop it', loadErrorText(e));
    } finally {
      stopping = { ...stopping, [d.id]: false };
    }
  }
</script>

<ul class="handoffs" aria-label="Work handed between {agent.name} and other agents" data-testid="pa-handoffs">
  {#each items as d (d.id)}
    {@const live = d.status === 'running'}
    <li>
      <p class="when">{who(d)}</p>
      <div class="work" data-status={d.status}>
        <div class="top">
          <span class="dot {d.status}" aria-hidden="true"></span>
          <button type="button" class="ask" dir="auto" title="Open the thread: {d.task}" onclick={() => router.go(`threads/${d.id}`)}>{firstLine(d.task) || 'Handed-over work'}</button>
          {#if live && editable}<button type="button" class="btn small ghost" disabled={stopping[d.id]} aria-label="Stop “{firstLine(d.task)}”" onclick={() => void stop(d)}>Stop</button>{/if}
        </div>
        <p class="state" dir="auto">
          {#if live}{now(d)}{:else}{WORDS[d.status] ?? d.status}{#if d.summary}: {firstLine(d.summary)}{/if}{/if}{#if !live && !d.delivered_at} · reporting back…{/if}
        </p>
      </div>
    </li>
  {/each}
</ul>

<style>
  .handoffs { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 14px; inline-size: 100%; }
  .when { margin: 0 0 14px; text-align: center; font-size: var(--fs-xs); color: var(--text-dim); }
  .work { padding: 14px; border: 1px solid var(--separator); border-radius: var(--radius-l); background: var(--surface); text-align: start; }
  .top { display: flex; align-items: center; gap: var(--sp-4); }
  .dot { flex: none; inline-size: 8px; block-size: 8px; border-radius: 50%; background: var(--text-dim); }
  .dot.running, .dot.done { background: var(--success); }
  .dot.failed, .dot.interrupted { background: var(--danger); }
  .dot.stopped { background: var(--warning); }
  .ask { flex: 1; min-inline-size: 0; padding: 0; border: 0; background: none; color: var(--text); font: inherit; font-size: var(--fs-m); font-weight: 600; text-align: start; overflow-wrap: anywhere; cursor: pointer; }
  .ask:hover { text-decoration: underline; }
  .state { margin: 4px 0 0; font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  @media (max-width: 640px) { .top > button { min-block-size: 44px; } }
</style>
