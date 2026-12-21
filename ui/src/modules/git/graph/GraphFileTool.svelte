<script lang="ts">
  import type { FileToolRequest } from '../../../lib/diff/gitBridge.svelte';
  import { focusAppContent } from '../../../lib/announce.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';

  let { repoId, fileTool }: { repoId: string; fileTool: FileToolRequest } = $props();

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
  {#if fileTool.kind === 'history'}
    <LazyMount lazy={FileHistoryLazy} what="the file history" variant="panel" props={{ repoId, path: fileTool.path }} />
  {:else if fileTool.kind === 'blame'}
    <LazyMount lazy={BlameLazy} what="the blame view" variant="panel" props={{ repoId, path: fileTool.path, rev: fileTool.rev, line: fileTool.line }} />
  {:else}
    <LazyMount lazy={CompareLazy} what="the comparison" variant="panel" props={{ repoId, base: fileTool.base ?? '', rev: fileTool.rev ?? '' }} />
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
