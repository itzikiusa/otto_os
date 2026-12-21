<script lang="ts">
  import { requestJsonError } from './requestJson';
  let { body, locateSyntaxError }: {
    body: string;
    locateSyntaxError: (error: NonNullable<ReturnType<typeof requestJsonError>>) => void;
  } = $props();
  const problem = $derived(requestJsonError(body));
</script>

{#if problem}
  <button type="button" class="btn small json-err" onclick={() => problem && locateSyntaxError(problem)}>
    Invalid JSON · Go to line {problem.line}, column {problem.column}
  </button>
{/if}

<style>
  .json-err { margin: 0; padding: 4px 8px; border-radius: var(--radius-s); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-xs); }
</style>
