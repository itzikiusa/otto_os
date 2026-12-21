<script lang="ts">
  // What people told a step (its `human_log`: answers, checks, notes, live
  // messages), under
  // the step's name — newest last, the last three shown, the rest one click.
  import Icon from '../../../lib/components/Icon.svelte';
  import type { HumanEntry } from '../../../lib/api/types';
  import { clockTime } from './runWords';
  import { humanLine } from './runWaits';

  let { entries }: { entries: readonly HumanEntry[] } = $props();
  let all = $state(false);
  const shown = $derived(all ? entries : entries.slice(-3));
  const icon = (h: HumanEntry) => (h.kind === 'answer' || (h.kind === 'steer' && h.delivered) ? 'comment' : h.kind === 'verify' ? 'userCheck' : 'note');
</script>

{#if entries.length}
  <ul class="hlog" aria-label="What people told this step" data-testid="wf-step-human-log">
    {#if entries.length > shown.length}
      <li><button type="button" class="more" onclick={() => (all = true)}>{entries.length - shown.length} earlier</button></li>
    {/if}
    {#each shown as h, i (`${h.at}:${i}`)}
      <li><Icon name={icon(h)} size={12} /><span class="txt" dir="auto">{humanLine(h)}</span><span class="at">{clockTime(h.at)}</span></li>
    {/each}
  </ul>
{/if}

<style>
  .hlog { display: flex; flex-direction: column; gap: 2px; margin: var(--sp-3) 0 0; padding: 0; list-style: none; font-size: var(--fs-s); }
  .hlog li { display: flex; align-items: baseline; gap: var(--sp-2); min-inline-size: 0; }
  .hlog :global(svg) { flex: none; color: var(--text-dim); align-self: center; }
  .txt { flex: 1; min-inline-size: 0; overflow-wrap: anywhere; }
  .at { flex: none; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .more { padding: 0; border: 0; background: none; color: var(--accent-text); font: inherit; cursor: pointer; }
</style>
