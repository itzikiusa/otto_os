<script lang="ts">
  // At-a-glance capabilities in the agent's Routines pane.
  import { router } from '../../lib/router.svelte';
  import type { PersonalAgent, PersonalAgentAutonomy, PersonalAgentSchedule } from '../../lib/api/types';
  import { agentCapabilityChips } from './agentCapabilities';

  interface Props {
    agent: PersonalAgent;
    autonomy?: PersonalAgentAutonomy;
    schedules: readonly PersonalAgentSchedule[];
  }
  let { agent, autonomy, schedules }: Props = $props();

  const chips = $derived(agentCapabilityChips(agent, autonomy, schedules));
</script>

{#if chips.length > 0}
  <div class="cap-strip" role="group" aria-label="Agent capabilities" data-testid="pa-capability-strip">
    {#each chips as c (c.id)}
      <button
        type="button"
        class="chip {c.tone === 'warning' ? 'warn' : c.tone}"
        title={c.title}
        onclick={() => router.go(`personal-agents/${agent.id}/${c.tab}`)}
      >
        {c.label}
      </button>
    {/each}
  </div>
{/if}

<style>
  .cap-strip {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-3);
    padding: var(--sp-3) var(--sp-5);
    border-block-end: 1px solid var(--separator);
  }
</style>
