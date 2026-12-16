<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';

  interface Problem {
    text: string;
    nodeId: string | null;
    /** A connection's problem (a bad condition, a dangling edge). */
    edgeId?: string | null;
    warning: boolean;
  }

  interface Props {
    problems: readonly Problem[];
    onlyWarnings: boolean;
    showProblems: boolean;
    onfocusnode?: (nodeId: string) => void;
    onfocusedge?: (edgeId: string) => void;
  }
  let { problems, onlyWarnings, showProblems = $bindable(), onfocusnode, onfocusedge }: Props = $props();
</script>

{#if problems.length}
  <div class="ed-problems" class:warn={onlyWarnings} data-testid="wf-editor-problems">
    <Icon name="warning" size={12} />{plural(problems.length, onlyWarnings ? 'warning' : 'problem')} ·
    <button type="button" class="ed-link" aria-expanded={showProblems} onclick={() => (showProblems = !showProblems)}>
      {showProblems ? 'Hide' : 'Show'}
    </button>
    {#if showProblems}
      <ul>
        {#each problems as p, i (i)}
          <li class:warn={p.warning}>
            {#if p.nodeId && onfocusnode}
              <button type="button" class="ed-prob-btn" onclick={() => onfocusnode(p.nodeId!)}>{p.warning ? 'Warning: ' : ''}{p.text}</button>
            {:else if p.edgeId && onfocusedge}
              <button type="button" class="ed-prob-btn" onclick={() => onfocusedge(p.edgeId!)}>{p.warning ? 'Warning: ' : ''}{p.text}</button>
            {:else}
              {p.warning ? 'Warning: ' : ''}{p.text}
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  </div>
{/if}

<style>
  .ed-problems { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px var(--sp-4); border-block-end: 1px solid var(--border); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-s); }
  .ed-problems.warn { background: var(--warning-soft); color: var(--warning); }
  .ed-problems li.warn { color: var(--text-dim); }
  .ed-problems ul { max-block-size: 22dvh; overflow-y: auto; overflow-wrap: anywhere; flex-basis: 100%; margin: 0; padding-inline-start: var(--sp-5); color: var(--text); }
  .ed-link, .ed-prob-btn { border: none; background: none; padding: 0; color: inherit; font: inherit; text-align: start; text-decoration: underline; cursor: pointer; }
  .ed-prob-btn:hover { color: var(--accent-text); }
</style>
