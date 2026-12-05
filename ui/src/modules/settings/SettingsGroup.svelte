<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { AriaRole } from 'svelte/elements';

  interface Props {
    title?: string;
    class?: string;
    role?: AriaRole;
    'aria-label'?: string;
    testid?: string;
    children: Snippet;
    actions?: Snippet;
    footer?: Snippet;
  }

  let { title, class: className = '', role, 'aria-label': label, testid, children, actions, footer }: Props = $props();
</script>

<section class="settings-group {className}">
  {#if title || actions}
    <div class="group-heading">
      {#if title}<h2 class="section-title">{title}</h2>{/if}
      {@render actions?.()}
    </div>
  {/if}
  <div class="group-rows" {role} aria-label={label} data-testid={testid}>
    {@render children()}
  </div>
  {@render footer?.()}
</section>

<style>
  .settings-group {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 8px;
    min-inline-size: 0;
    max-inline-size: var(--settings-col);
  }
  .settings-group + :global(.settings-group) {
    margin-block-start: var(--sp-7);
  }
  .group-heading {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 8px;
  }
  .section-title {
    margin: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    letter-spacing: 0.06em;
    text-transform: uppercase;
  }
  .group-rows {
    min-inline-size: 0;
    border-block-start: 1px solid var(--separator);
  }
  .group-rows > :global(:not(.sr-only)) {
    padding-block: 12px;
    border-block-end: 1px solid var(--separator);
  }
</style>
