<script lang="ts">
  // The run's activity, newest first, folded by default: steps started,
  // retried, waited, asked, finished and failed (their phase marks and
  // times), and what people did (answers, checks, notes) — runWaits.ts
  // runActivityLog. A line names its step; a click opens it.
  import Icon from '../../../lib/components/Icon.svelte';
  import type { WorkflowRun } from '../../../lib/api/types';
  import { clockTime } from './runWords';
  import { runActivityLog } from './runWaits';

  interface Props {
    run: WorkflowRun;
    nodeName: (id: string) => string;
    onopenstep: (nodeId: string) => void;
  }
  let { run, nodeName, onopenstep }: Props = $props();
  let open = $state(false);
  const CAP = 40;
  let all = $state(false);
  // Built only while open: a closed log costs nothing on live ticks.
  const lines = $derived(open ? runActivityLog(run, nodeName) : []);
  const shown = $derived(all ? lines : lines.slice(0, CAP));
</script>

<section class="log" data-testid="wf-activity-log">
  <button type="button" class="toggle" aria-expanded={open} onclick={() => (open = !open)}>
    <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />Activity
  </button>
  {#if open}
    {#if lines.length}
      <ol class="lines">
        {#each shown as l (l.key)}
          {@const id = l.nodeId}
          <li class={l.tone} class:human={l.human}>
            <span class="at">{clockTime(new Date(l.at).toISOString())}</span>
            {#if id}
              <button type="button" class="txt" onclick={() => onopenstep(id)}><span dir="auto">{l.text}</span></button>
            {:else}
              <span class="txt" dir="auto">{l.text}</span>
            {/if}
          </li>
        {/each}
      </ol>
      {#if lines.length > CAP}<button type="button" class="more" aria-expanded={all} onclick={() => (all = !all)}>{all ? 'Show fewer' : `Show all ${lines.length}`}</button>{/if}
    {:else}
      <p class="none">Nothing happened yet.</p>
    {/if}
  {/if}
</section>

<style>
  .log { display: flex; flex-direction: column; gap: var(--sp-2); min-inline-size: 0; }
  .toggle, .more {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    align-self: flex-start;
    padding: var(--sp-1) 0;
    border: 0;
    background: none;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    font-weight: 600;
    cursor: pointer;
  }
  .toggle:hover, .more:hover { color: var(--text); }
  .more { font-weight: 400; color: var(--accent-text); }
  .lines { display: flex; flex-direction: column; margin: 0; padding: 0; list-style: none; font-size: var(--fs-s); }
  .lines li { display: flex; align-items: baseline; gap: var(--sp-3); padding-block: 2px; min-inline-size: 0; }
  .at { flex: none; min-inline-size: 5ch; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .txt { flex: 1; min-inline-size: 0; padding: 0; border: 0; background: none; color: var(--text); font: inherit; text-align: start; overflow-wrap: anywhere; }
  button.txt { cursor: pointer; }
  button.txt:hover { text-decoration: underline; }
  .human .txt { font-weight: 500; }
  .danger .txt { color: var(--danger); }
  .warning .txt { color: var(--warning); }
  .none { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
</style>
