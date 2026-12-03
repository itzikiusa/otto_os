<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';

  let { title, body, collapseBody }: { title: string; body: string; collapseBody: boolean } = $props();
</script>

<div class="failed" data-testid="wf-step-error">
  <p class="ftitle" dir="auto"><Icon name="x" size={13} />{title}</p>
  {#if body}
    {#if collapseBody}
      <details class="fmore" data-testid="wf-step-error-details">
        <summary class="fsum"><Icon name="chevronRight" size={12} /><span>Details</span></summary>
        <p class="fbody" dir="auto">{body}</p>
      </details>
    {:else}
      <p class="fbody" dir="auto">{body}</p>
    {/if}
  {/if}
</div>

<style>
  .failed {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    margin-block-start: var(--sp-4);
    padding: var(--sp-4) var(--sp-5);
    border: 1px solid var(--danger);
    border-radius: var(--radius-m);
    background: var(--danger-soft);
  }
  .ftitle {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--danger);
    overflow-wrap: anywhere;
  }
  .ftitle :global(svg) {
    flex: none;
    margin-block-start: var(--sp-1);
  }
  .fmore {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .fsum {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    align-self: flex-start;
    padding: 0;
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--danger);
    list-style: none;
    cursor: pointer;
  }
  .fsum::-webkit-details-marker {
    display: none;
  }
  .fsum:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
    border-radius: var(--radius-s);
  }
  .fmore[open] > .fsum :global(svg) {
    transform: rotate(90deg);
  }
  @media (pointer: coarse) {
    .fsum {
      min-block-size: var(--hit-min);
    }
  }
  .fbody {
    margin: 0;
    font-size: var(--fs-s);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
</style>
