<script lang="ts">
  import type { Snippet } from 'svelte';
  import StatusDot from '../../lib/components/StatusDot.svelte';
  import type { SessionStateInfo } from '../../lib/status';
  import type { StatusWord } from '../../lib/statusWords';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import PaneWorkspace from './PaneWorkspace.svelte';

  let { state, word, hint, workspaceId, tight = false, children }: {
    state: SessionStateInfo;
    word: StatusWord;
    hint?: string | null;
    /** Named after the title while All workspaces is on. */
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
  {:else}
    <div class="lead">
      <span class="word {word.tone}" data-testid="pane-status" data-state={state.key} title={hint ?? state.hint ?? state.label}>{word.word}</span>
      {#if viewport.navDrawer}<PaneWorkspace id={workspaceId} />{/if}
    </div>
  {/if}
  {@render children()}
  {#if !tight && !viewport.navDrawer}<PaneWorkspace id={workspaceId} />{/if}
</div>

<style>
  .identity, .lead { display: contents; }
  .word {
    flex: none;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .word:is(.warning, .danger, .success) { font-weight: 600; }
  .word.warning { color: var(--warning); }
  .word.danger { color: var(--danger); }
  .word.success { color: var(--success); }

  @container pane (width < 200px) {
    .word:not(.warning, .danger, .success) { flex-shrink: 100; }
  }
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
  .stacked .word {
    font-size: var(--fs-xs);
    line-height: 1.2;
  }
</style>
