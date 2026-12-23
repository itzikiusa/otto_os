<script lang="ts">
  // Zoom one pane of a split or one tile to the whole canvas, and back. The
  // header of such a pane (`quiet-head`) shows the title, the workspace, the
  // state, ⋯ and End; the rest comes with the pointer or the keyboard focus,
  // and is in ⋯ too.
  import Icon from '../../lib/components/Icon.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';

  let { id, noun = 'session' }: { id: string; noun?: 'session' | 'thread' } = $props();
  const maximized = $derived(ws.maximizedId === id);
  const label = $derived(!maximized ? `Zoom in on this ${noun}` : noun === 'thread' ? 'Restore layout' : ws.viewMode === 'tiled' ? 'Restore tiled view' : 'Restore split view');
</script>

<button type="button" class="icon-btn pane-zoom" aria-pressed={maximized} title={label} aria-label={label}
  onmousedown={(e) => e.stopPropagation()} onclick={() => ws.toggleMaximize(id)}>
  <Icon name={maximized ? 'minimize' : 'maximize'} size={13} />
</button>

<style>
  .pane-zoom { flex-shrink: 0; }
  @media (hover: hover) {
    /* Kept focusable, so Tab brings them back. */
    :global(.quiet-head:not(:hover, :focus-within) > :is(.segmented, .pane-zoom, .pane-tasks, .pane-where, .tpane-where, .ui-ctl:not(.on, .asked))) {
      position: absolute;
      inline-size: 1px;
      block-size: 1px;
      padding: 0;
      border: 0;
      overflow: hidden;
      clip-path: inset(50%);
    }
  }
  @container pane (width < 420px) {
    .pane-zoom { display: none; }
  }
</style>
