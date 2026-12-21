<script lang="ts">
  import type { StateArchive } from '../../lib/api/types';
  import { api } from '../../lib/api/client';
  import { announceShown } from '../../lib/announce.svelte';
  import { recoveryTasks } from './recoveryPlan';
  import { loadErrorText } from '../../lib/loadError';
  let { archive }: { archive: StateArchive } = $props();
  const tasks = $derived(recoveryTasks(archive));
  const bindings = $derived(tasks.flatMap(t => t.binding ? [t.binding] : []));
  const done = $state<Record<number, boolean>>({});
  let verified = $state<string[]>([]);
  let checking = $state(false);
  let error = $state('');
  const complete = $derived(tasks.filter((t,i) => t.binding ? verified.includes(t.binding) : done[i]).length);
  async function check() {
    verified = []; checking = true; error = '';
    try {
      const found: string[] = [];
      for (let i=0; i<bindings.length; i+=100) {
        found.push(...await api.post<string[]>('/state/archive/preview', { check_bindings: bindings.slice(i,i+100) }));
      }
      verified = found;
    } catch (e) { error = loadErrorText(e); }
    finally { checking = false; }
  }
</script>
{#if tasks.length}
  <details open>
    <summary>After restore · {complete} of {tasks.length} checked</summary>
    <p>Check each area before using restored data. Progress lasts while this result is open.</p>
    <ul>
      {#each tasks as task,i}
        <li><label>
          {#if task.binding}
            <input type="checkbox" disabled checked={verified.includes(task.binding)} />
          {:else}
            <input type="checkbox" bind:checked={done[i]} />
          {/if}
          <strong>{task.owner}</strong> · {task.text}
        </label></li>
      {/each}
    </ul>
    {#if bindings.length}
      <p>Otto looks for saved account credentials in the local Keychain. Review any remaining items manually. No external services are contacted.</p>
      <button class="btn" disabled={checking} onclick={check}>{checking ? 'Checking…' : 'Verify local credentials'}</button>
      <p role="status">{verified.length} of {bindings.length} bindings found</p>
    {/if}
    {#if error}<p class="issue" use:announceShown={{text:error,assertive:true}}>{error}</p>{/if}
    {#if archive.records.scheduled_tasks?.length && complete === tasks.length && !checking}
      <a href="#/scheduled-tasks">Review inactive schedules</a>
    {/if}
  </details>
{/if}
<style>
  details { margin-block-start: 12px; font-size: var(--fs-s); overflow-wrap: anywhere; }
  summary { cursor: pointer; }
  ul { max-block-size: 240px; overflow: auto; list-style: none; padding: 0; }
  li { margin-block: 6px; }
  .issue { color: var(--danger); }
</style>
