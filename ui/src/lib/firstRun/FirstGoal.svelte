<script lang="ts">
  import { goals, goalIds, type Goal } from './starter';
  let { goal, onchange, customQuestion = false, localCheck = false, optional = false }: { goal: Goal | ''; onchange: (goal: Goal | '') => void; customQuestion?: boolean; localCheck?: boolean; optional?: boolean } = $props();
</script>

<label>What would you like to do?
  <select class="input" value={goal} onchange={e => onchange(e.currentTarget.value as Goal | '')}>
    {#if optional}<option value="">Decide later</option>{/if}
    {#each goalIds as id (id)}<option value={id}>{goals[id].label}</option>{/each}
  </select>
</label>
{#if goal === 'question' && customQuestion}
  <p>{localCheck ? 'You can still check Git status locally. ' : ''}Custom questions need a signed-in agent for a tailored answer in Threads.</p>
{:else if goal}
  <p>{goals[goal].needs} {goals[goal].result}</p>
{/if}

<style>
  label { display: grid; gap: 6px; font-size: var(--fs-s); font-weight: 600; }
  select { min-width: 0; max-width: 100%; font-weight: 400; }
  p { margin-block: 8px; font-size: var(--fs-s); color: var(--text-dim); line-height: 1.5; }
</style>
