<script lang="ts">
  import type { ArtifactResults } from '../artifactResults.svelte';
  import { sourceHint } from '../artifactSearch';
  let { results, input }: { results: ArtifactResults; input: HTMLInputElement | null | undefined } = $props();
</script>

{#if results.query.help}
  <span>{sourceHint}</span>
{:else if results.more}
  <button type="button" class="btn small" onmousedown={(e) => e.preventDefault()} onclick={() => { results.next(); input?.focus(); }}>
    More matches ({results.more} left)
  </button>
{/if}
