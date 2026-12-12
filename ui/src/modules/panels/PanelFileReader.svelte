<script lang="ts">
  // Loaded alongside the file read. Hierarchy-only views never load this pane.
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { codeWrap } from '../../lib/stores/codeWrap.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyCodeEditor from '../../lib/components/LazyCodeEditor.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import type { FsRead } from '../../lib/api/types';

  interface Props {
    viewerFile: FsRead | null;
    viewerName: string;
    viewerLoading: boolean;
    viewerError: string;
    viewerGotoLine: number | null;
    viewerGotoCol: number | null;
    effectiveRoot: string;
    openPath: (path: string, line?: number, col?: number) => Promise<void>;
    openInIde: (path: string, isDir: boolean) => void;
    closeViewer: () => void;
    retry: () => void;
  }
  let {
    viewerFile, viewerName, viewerLoading, viewerError, viewerGotoLine, viewerGotoCol,
    effectiveRoot, openPath, openInIde, closeViewer, retry,
  }: Props = $props();

  const FilePreview = lazyComponent(() => import('../../lib/components/FilePreview.svelte'));
  let previewMode = $state(true);
  $effect.pre(() => { previewMode = viewerGotoLine == null && !viewerLoading; });
  const canPreview = $derived(/\.(md|markdown|mdx|html?)$/i.test(viewerName));

  function fileMenu(event: MouseEvent, file: FsRead): void {
    const label = file.truncated ? 'preview' : 'contents';
    ctxMenu.showAt(event.currentTarget as HTMLElement, [
      { label: codeWrap.enabled ? 'Disable line wrap' : 'Wrap lines', icon: 'wrap', action: () => codeWrap.toggle() },
      { label: 'Open in IDE', icon: 'ide', action: () => openInIde(file.path, false) },
      { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(file.path, 'path') },
      { label: `Copy ${label}`, icon: 'copy', action: () => void copyWithToast(file.content, label) },
    ], { align: 'end' });
  }
</script>

<div class="viewer-pane">
  <div class="viewer-header">
    <span class="viewer-name" title={viewerFile?.path ?? viewerName}>
      <Icon name="file" size={12} />
      <span class="viewer-name-text">{viewerName}</span>
    </span>
    {#if viewerFile?.truncated}
      <span class="truncated-mark dim" title="File truncated at ~400 KB">truncated</span>
    {/if}
    {#if canPreview}
      <div class="preview-toggle">
        <button type="button" class="pv" class:active={!previewMode} aria-pressed={!previewMode} onclick={() => (previewMode = false)}>Source</button>
        <button type="button" class="pv" class:active={previewMode} aria-pressed={previewMode} onclick={() => (previewMode = true)}>Preview</button>
      </div>
    {/if}
    {#if viewerFile}
      <button type="button" class="icon-btn ft-vact" title="File actions" aria-label="File actions" aria-haspopup="menu" onclick={(e) => viewerFile && fileMenu(e, viewerFile)}>
        <Icon name="more" size={14} />
      </button>
    {/if}
    <button type="button" class="close-btn icon-btn" onclick={closeViewer} title="Close viewer" aria-label="Close viewer">
      <Icon name="x" size={12} />
    </button>
  </div>
  {#if viewerLoading}
    <div class="loading"><Skeleton rows={8} height={14} label={viewerName} /></div>
  {:else if viewerError}
    <div class="load-pad"><LoadState what={viewerName || 'this file'} variant="compact" error={viewerError} onretry={() => retry()} /></div>
  {:else if viewerFile}
    {#if canPreview && previewMode}
      <LazyMount lazy={FilePreview} what="the preview" variant="panel" props={{
        path: viewerFile.path, text: viewerFile.content, root: effectiveRoot,
        htmlControls: false, onOpenLink: (path: string) => void openPath(path),
      }} />
    {:else}
      <div class="code-scroll" dir="ltr">
        <LazyCodeEditor
          path={viewerFile.path}
          content={viewerFile.content}
          root={effectiveRoot}
          lsp
          onDefinitionJump={(target) => {
            if (target.path) void openPath(target.path, target.line, target.column);
          }}
          wrap={codeWrap.enabled}
          gotoLine={viewerGotoLine}
          gotoCol={viewerGotoCol}
          readOnly
        />
      </div>
    {/if}
  {/if}
</div>

<style>
  /* Viewer */
  .viewer-pane { flex: 1 1 0; display: flex; flex-direction: column; overflow: hidden; min-height: 80px; }
  .viewer-header {
    display: flex;
    align-items: center;
    gap: 4px;
    padding-block: 4px;
    padding-inline: 8px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
    flex-shrink: 0;
    min-inline-size: 0;
  }
  .viewer-name {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    font-family: var(--font-mono);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1;
    min-inline-size: 0;
    color: var(--text);
  }
  .viewer-name-text { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; }
  .truncated-mark {
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: 4px;
    border-radius: var(--radius-s);
    background: var(--accent-soft);
    color: var(--accent-text);
    flex-shrink: 0;
  }
  .ft-vact, .close-btn { flex-shrink: 0; inline-size: 22px; block-size: 22px; }
  .code-scroll { flex: 1; overflow: hidden; min-height: 0; }
  .preview-toggle { display: inline-flex; gap: 2px; margin-inline-start: auto; }
  .pv {
    block-size: 20px;
    padding-block: 0;
    padding-inline: 8px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
    border-radius: var(--radius-s);
  }
  .pv.active { background: var(--accent-soft); color: var(--accent-text); }
  @media (pointer: coarse) {
    .ft-vact, .close-btn, .pv { min-inline-size: var(--hit-min); block-size: var(--hit-min); }
  }
  .loading { padding: 12px; font-size: var(--fs-s); }
  .load-pad { padding: 12px; }
</style>
