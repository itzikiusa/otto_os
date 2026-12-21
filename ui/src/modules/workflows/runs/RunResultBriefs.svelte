<script lang="ts">
  // Under a finished run's Result: what each step did, in one line (its
  // brief) — the run's story at a glance; a step opens on a click.
  import Icon from '../../../lib/components/Icon.svelte';
  import type { StepItem } from './stepOrder';

  let { steps, onopenstep }: { steps: readonly StepItem[]; onopenstep: (nodeId: string) => void } = $props();
  const briefs = $derived(steps.filter((s) => s.node.brief?.trim() && !s.kind.endsWith('_trigger')));
</script>

{#if briefs.length}
  <section class="briefs" aria-label="What each step did" data-testid="wf-result-briefs">
    <h4>What each step did</h4>
    <ol>
      {#each briefs as s (s.id)}
        <li class:failed={s.node.status === 'error'}>
          <Icon name={s.node.status === 'error' ? 'x' : s.node.status === 'skipped' ? 'minus' : 'check'} size={12} />
          <button type="button" class="nm" onclick={() => onopenstep(s.id)}><span dir="auto">{s.name}</span></button>
          <span class="br" dir="auto">{s.node.brief}</span>
        </li>
      {/each}
    </ol>
  </section>
{/if}

<style>
  .briefs { margin-block-start: var(--sp-6); }
  h4 { margin: 0 0 var(--sp-2); font-size: var(--fs-s); font-weight: 600; color: var(--text-dim); }
  ol { display: flex; flex-direction: column; gap: var(--sp-2); margin: 0; padding: 0; list-style: none; font-size: var(--fs-m); }
  li { display: grid; grid-template-columns: auto minmax(0, 12rem) minmax(0, 1fr); align-items: baseline; gap: var(--sp-3); }
  li :global(svg) { color: var(--success); align-self: center; }
  li.failed :global(svg) { color: var(--danger); }
  .nm { padding: 0; border: 0; background: none; color: var(--accent-text); font: inherit; text-align: start; cursor: pointer; overflow-wrap: anywhere; }
  .br { color: var(--text-dim); overflow-wrap: anywhere; }
  @media (max-width: 640px) {
    li { grid-template-columns: auto minmax(0, 1fr); }
    .br { grid-column: 2; }
  }
</style>
