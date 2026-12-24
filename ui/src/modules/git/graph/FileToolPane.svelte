<script lang="ts">
  // A file's history / blame, or a comparison, in History's Detail pane
  // (opened through `gitBridge`; GraphView owns the pane and its title).
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { focusAppContent } from '../../../lib/announce.svelte';
  import type { gitBridge } from '../../../lib/diff/gitBridge.svelte';

  let { repoId, tool }: { repoId: string; tool: NonNullable<typeof gitBridge.fileTool> } = $props();

  const FileHistoryLazy = lazyComponent(() => import('../FileHistoryPanel.svelte'));
  const BlameLazy = lazyComponent(() => import('../BlamePanel.svelte'));
  const CompareLazy = lazyComponent(() => import('./ComparePane.svelte'));

  /** Move focus into the file tool on open and back to its opener (the diff
   *  header's ⋯, still mounted under it) on close, never down to <body>. */
  function toolFocus(el: HTMLElement): () => void {
    const prev = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    el.focus({ preventScroll: true });
    return () => {
      const hadFocus = el.contains(document.activeElement);
      requestAnimationFrame(() => {
        if (!hadFocus && document.activeElement && document.activeElement !== document.body) return;
        if (prev?.isConnected) prev.focus({ preventScroll: true });
        else void focusAppContent();
      });
    };
  }
</script>

<div class="file-tool" tabindex="-1" {@attach toolFocus}>
  {#if tool.kind === 'history'}
    <LazyMount lazy={FileHistoryLazy} what="the file history" variant="panel" props={{ repoId, path: tool.path }} />
  {:else if tool.kind === 'blame'}
    <LazyMount lazy={BlameLazy} what="the blame view" variant="panel" props={{ repoId, path: tool.path, rev: tool.rev, line: tool.line }} />
  {:else}
    <LazyMount lazy={CompareLazy} what="the comparison" variant="panel" props={{ repoId, base: tool.base ?? '', rev: tool.rev ?? '' }} />
  {/if}
</div>

<style>
  .file-tool {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .file-tool:focus {
    outline: none;
  }
</style>
