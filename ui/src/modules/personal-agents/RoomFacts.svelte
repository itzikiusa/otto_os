<script lang="ts">
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import type { PersonalAgentMemories } from '../../lib/api/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';

  let { roomId, members }: { roomId: string; members: string[] } = $props();
  let active = $state('');
  let facts = $state<PersonalAgentMemories | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);
  const agent = $derived(members.includes(active) ? active : members[0]);
  $effect(() => {
    const id = agent;
    const room = roomId;
    void retry;
    let stale = false;
    facts = null;
    error = null;
    if (id) {
      void personalAgentsApi.roomMemories(id, room).then(
        (data) => { if (!stale) facts = data; },
        (e) => { if (!stale) error = loadErrorText(e); },
      );
    }
    return () => { stale = true; };
  });
</script>

{#if members.length}
  <label>Shared facts from
    <select class="input" value={agent} onchange={(e) => (active = e.currentTarget.value)}>
      {#each members as id (id)}<option value={id}>{personalAgents.agent(id)?.name ?? 'Removed agent'}</option>{/each}
    </select>
  </label>
  <LoadState variant="compact" what="shared facts" loading={!facts && !error} {error} empty={!facts?.items.length}
    onretry={() => retry++}>
    {#snippet emptyView()}<p>No facts shared here. Add one in the agent’s Memory tab under Background.</p>{/snippet}
    {#each facts?.items ?? [] as fact (fact.line)}
      <p dir="auto">{fact.text} <span>· Owner context, line {fact.line + 1}</span></p>
    {/each}
  </LoadState>
{/if}

<style>
  label { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; }
  select { max-inline-size: 100%; }
  span { color: var(--text-dim); }
</style>
