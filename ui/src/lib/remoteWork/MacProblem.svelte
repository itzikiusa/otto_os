<script lang="ts">
  // Why something could not be done for one Mac, in full, beside that Mac.
  import Notice from '../components/Notice.svelte';
  import type { MacProblem } from './problems';

  let { problem, ondismiss }: { problem: MacProblem; ondismiss: () => void } = $props();
</script>

<div class="problem">
  <Notice tone="danger" title={problem.title} announce="{problem.title}. {problem.text}" {ondismiss}
    dismissLabel="Dismiss the message about {problem.name}" testid="mac-problem">{problem.text}</Notice>
</div>

<style>
  /* A line of its own in a row that wraps. */
  .problem { flex: 1 0 100%; min-inline-size: 0; overflow: hidden; border-radius: var(--radius-m); background: var(--surface); }
</style>
