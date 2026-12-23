<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import type { CheckLine } from './repoModel';
  let { lines }: { lines: readonly CheckLine[] } = $props();
</script>

<ul class="checks">
  {#each lines as line (line.id)}
    <li class:warn={!line.ok}>
      <Icon name={line.ok ? 'check' : 'warning'} size={14} />
      {#if line.detail?.length}
        <details>
          <summary>{line.text}</summary>
          <ul class="detail">{#each line.detail as d, i (i)}<li dir="ltr">{d}</li>{/each}</ul>
        </details>
      {:else}
        <span>{line.text}</span>
      {/if}
    </li>
  {/each}
</ul>

<style>
  .checks { list-style: none; margin: 0; padding: 0; font-size: var(--fs-m); }
  .checks > li { display: flex; gap: 8px; align-items: flex-start; min-block-size: 32px; padding-block: 6px; }
  .checks > li > :global(svg) { color: var(--success); flex-shrink: 0; margin-block-start: 2px; }
  .checks > li.warn > :global(svg) { color: var(--warning); }
  details { min-inline-size: 0; }
  summary { cursor: pointer; }
  .detail { margin: 6px 0 0; padding-inline-start: 16px; max-block-size: 160px; overflow-y: auto; font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); }
  .detail li { overflow-wrap: anywhere; }
</style>
