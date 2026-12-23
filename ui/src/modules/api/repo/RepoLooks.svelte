<script lang="ts">
  // Places that look like a route and could not be read, and routes only the
  // documentation has. Never left out.
  import type { RepoLook } from '../../../lib/api/types';
  import RepoPlace from './RepoPlace.svelte';
  import { documentedOnly } from './repoModel';
  interface Props { looks: readonly RepoLook[]; root: string }
  let { looks, root }: Props = $props();
</script>

<ul class="looks">
  {#each looks as look, i (`${look.file}:${look.line}:${i}`)}
    <li>
      {#if documentedOnly(look)}
        <code class="route" dir="ltr">{look.text}</code>
        <span class="reason">{look.reason}</span>
        <span class="doc" dir="ltr">{look.file}</span>
      {:else}
        <RepoPlace {root} file={look.file} line={look.line} />
        <span class="reason">{look.reason}</span>
        <code dir="ltr">{look.text}</code>
      {/if}
    </li>
  {/each}
</ul>

<style>
  .looks { list-style: none; margin: 0; padding: 0; font-size: var(--fs-s); }
  li { display: grid; gap: 2px; padding: 8px; border-block-end: 1px solid var(--separator); }
  .reason { color: var(--text); }
  code { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; }
  code.route { font-size: var(--fs-s); color: var(--text); }
  .doc { font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; text-align: start; }
</style>
