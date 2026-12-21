<script lang="ts">
  import { plural } from '../../lib/plural';
  import { graphErrors } from './responseChecks';
  let { value, onpath }: { value: unknown; onpath: (path: string) => void } = $props();
  const errors = $derived(graphErrors(value));
</script>

{#if errors.length}
  <details open>
    <summary>{plural(errors.length, 'GraphQL error')}</summary>
    {#each errors as issue, index (index)}<!-- ui-guards: allow (read-only GraphQL errors) -->
      <div>
        {#if issue.path}
          <button class="btn ghost small mono" dir="ltr" title="Show partial data at this path"
            onclick={() => onpath(issue.path)}>{issue.path}</button>
        {/if}
        {issue.message}
      </div>
    {/each}
  </details>
{/if}

<style>
  details { flex: none; max-block-size: 160px; overflow: auto; padding: 8px; background: var(--warning-soft); border-radius: var(--radius-s); font-size: var(--fs-s); overflow-wrap: anywhere; }
  button { max-inline-size: 100%; white-space: normal; }
</style>
