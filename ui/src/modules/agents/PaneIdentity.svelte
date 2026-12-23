<script lang="ts">
  import type { Snippet } from 'svelte';
  import StatusDot from '../../lib/components/StatusDot.svelte';
  import type { SessionStateInfo } from '../../lib/status';
  import type { StatusWord } from '../../lib/statusWords';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import PaneStatus from './PaneStatus.svelte';
  import PaneWorkspace from './PaneWorkspace.svelte';

  let { state, word, hint, workspaceId, tight = false, children }: {
    state: SessionStateInfo;
    word: StatusWord;
    hint?: string | null;
    /** Named beside the title. */
    workspaceId?: string | null;
    tight?: boolean;
    children: Snippet;
  } = $props();
</script>

<!-- In the pushed phone view the back button and both tools need their full
     touch area. Give the title and the changing status the same available
     width, keeping the height of the existing toolbar. -->
<div class="identity" class:stacked={viewport.navDrawer}>
  {#if tight}
    <StatusDot {state} />
  {:else if viewport.navDrawer}
    <div class="lead"><PaneStatus {state} {word} {hint} /><PaneWorkspace id={workspaceId} /></div>
  {/if}
  {@render children()}
  {#if !tight && !viewport.navDrawer}<PaneWorkspace id={workspaceId} />{/if}
</div>

<style>
  .identity { display: contents; }
  .stacked {
    display: flex;
    flex: 1 1 auto;
    min-inline-size: 0;
    flex-direction: column;
    justify-content: center;
    align-items: stretch;
    text-align: center;
    gap: var(--sp-1);
  }
  .stacked > :global(button) {
    font-size: var(--fs-m);
    line-height: 1.25;
    text-align: center;
  }
  .stacked > .lead {
    order: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .stacked :global(.word) {
    font-size: var(--fs-xs);
    line-height: 1.2;
  }
</style>
