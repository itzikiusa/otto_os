<script lang="ts">
  // One place in the code: opens the IDE on that line.
  import { router } from '../../../lib/router.svelte';
  import { placeLabel, placeRoute } from './repoModel';

  interface Props { root: string; file: string; line?: number | null }
  let { root, file, line = null }: Props = $props();
  const route = $derived(placeRoute(root, file, line));
  const label = $derived(placeLabel(file, line));
  const full = $derived(line ? `${file}:${line}` : file);
</script>

{#if route}
  <button type="button" class="place mono ellipsis" dir="ltr" title="Open {full} in the IDE" aria-label="Open {full} in the IDE" onclick={() => router.go(route)}>{label}</button>
{:else}
  <span class="mono ellipsis" dir="ltr" title={full}>{label}</span>
{/if}

<style>
  .place {
    max-inline-size: 100%;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .place:hover { text-decoration: underline; }
  span { font-size: var(--fs-s); }
  @media (pointer: coarse) { .place { min-block-size: var(--hit-min); } }
</style>
