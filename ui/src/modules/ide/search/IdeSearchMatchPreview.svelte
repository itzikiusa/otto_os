<script lang="ts">
  import LoadState from '../../../lib/components/LoadState.svelte';
  // Bounded expandable match preview for large-file search hits (OT-16.18).
  // Cancels in-flight reads whenever the selected match changes.
  import type { IdeFileRangeResp } from '../../../lib/api/types';
  import { api } from '../../../lib/api/client';
  import { ide, type IdeSearchItem } from '../ideStore.svelte';
  import {
    createBoundedRangeChunkSource,
    expandMatchPreviewWindow,
    streamLargeFileMatchPreview,
    type LargeFileChunkSource,
    type LargeFileMatchPreview,
  } from '../shell/ideSearchEnhanced';

  let { item, queryLength }: { item: IdeSearchItem; queryLength: number } = $props();

  let preview = $state.raw<LargeFileMatchPreview | null>(null);
  let loading = $state(false);
  let activeSource: LargeFileChunkSource | null = null;
  let seq = 0;

  function buildSource(path: string, signal: AbortSignal): LargeFileChunkSource {
    const resolved = ide.resolvePath(path);
    const openTab = ide.tabs.find((t) => t.path === resolved);
    // Use in-memory buffer ONLY when the complete (non-truncated) file is already open.
    if (openTab && !openTab.truncated) {
      const text = ide.getBuffer(resolved);
      const allLines = text.replace(/\r\n?/g, '\n').split('\n');
      return {
        path: resolved,
        totalLines: allLines.length,
        totalBytes: text.length,
        readLineSlice: (startLine, endLine) => allLines.slice(Math.max(0, startLine - 1), endLine),
      };
    }
    // OT-16.18: for unopened or truncated large files, stream ONLY the requested bounded
    // line window via `/ide/fs/file-range` without downloading the whole file payload.
    return createBoundedRangeChunkSource(resolved, async (startLine, endLine) => {
      if (signal.aborted) return null;
      const resp = await api
        .get<IdeFileRangeResp>(
          `/ide/fs/file-range?${ide.targetQuery({
            path: resolved,
            start_line: String(startLine),
            end_line: String(endLine),
          })}`,
          signal,
        )
        .catch(() => null);
      if (signal.aborted || !resp || !Array.isArray(resp.lines)) return null;
      return {
        startLine: resp.start_line,
        endLine: resp.end_line,
        totalLines: resp.total_lines,
        totalBytes: resp.total_bytes,
        lines: resp.lines,
      };
    });
  }

  $effect(() => {
    const targetPath = item.path;
    const matchLine = item.line ?? 1;
    const matchColumn = item.column ?? 1;
    const matchLen = Math.max(1, queryLength);
    const mySeq = ++seq;
    const ctl = new AbortController();
    loading = true;
    preview = null;
    activeSource = null;

    void (async () => {
      const src = buildSource(targetPath, ctl.signal);
      if (ctl.signal.aborted || mySeq !== seq) return;
      activeSource = src;
      const res = await streamLargeFileMatchPreview({
        source: src,
        matchLine,
        matchColumn,
        matchLength: matchLen,
        beforeLines: 2,
        afterLines: 2,
      });
      if (!ctl.signal.aborted && mySeq === seq && res.lines.length > 0) {
        preview = res;
      }
    })().finally(() => {
      if (!ctl.signal.aborted && mySeq === seq) loading = false;
    });

    return () => ctl.abort();
  });

  async function expand(dir: 'above' | 'below'): Promise<void> {
    if (!preview || !activeSource) return;
    const mySeq = seq;
    const next = await expandMatchPreviewWindow(preview, activeSource, dir, 4);
    if (mySeq === seq) preview = next;
  }
</script>

{#if preview || loading}
  <div class="smp-box" data-testid="ide-search-match-preview">
    <div class="smp-head">
      <span class="smp-title" dir="ltr">
        {ide.relativePath(ide.resolvePath(item.path))}:{item.line ?? 1}
        {#if preview}
          · lines {preview.windowStartLine}–{preview.windowEndLine} / {preview.totalLines}
        {/if}
      </span>
      {#if preview}
        <div class="smp-actions">
          {#if preview.canExpandAbove}
            <button type="button" class="btn small ghost" onclick={() => void expand('above')}>↑ More</button>
          {/if}
          {#if preview.canExpandBelow}
            <button type="button" class="btn small ghost" onclick={() => void expand('below')}>↓ More</button>
          {/if}
        </div>
      {/if}
    </div>
    {#if preview}
      <div class="smp-lines" dir="ltr">
        {#each preview.lines as line (line.lineNumber)}
          <div class="smp-line" class:is-match={line.isMatchLine}>
            <span class="smp-ln">{line.lineNumber}</span>
            <span class="smp-code">
              {#if line.truncatedPrefix}…{/if}{#if line.isMatchLine && line.highlightStart !== null && line.highlightEnd !== null}{line.text.slice(0, line.highlightStart)}<mark class="smp-hl">{line.text.slice(line.highlightStart, line.highlightEnd)}</mark>{line.text.slice(line.highlightEnd)}{:else}{line.text}{/if}{#if line.truncatedSuffix}…{/if}
            </span>
          </div>
        {/each}
      </div>
    {:else}
      <LoadState what="the preview" loading variant="compact" rows={2} />
    {/if}
  </div>
{/if}

<style>
  .smp-box {
    display: flex; flex-direction: column; gap: var(--sp-1); flex-shrink: 0;
    padding: var(--sp-2) var(--sp-3); background: var(--surface-2);
    border: 1px solid var(--border); border-radius: var(--radius-s);
  }
  .smp-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); font-size: var(--fs-xs); color: var(--text-dim); }
  .smp-title { font-family: var(--font-mono); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .smp-actions { display: flex; align-items: center; gap: var(--sp-1); flex-shrink: 0; }
  .smp-lines { display: flex; flex-direction: column; max-block-size: 112px; overflow-y: auto; font-family: var(--font-mono); font-size: var(--fs-xs); }
  .smp-line { display: flex; gap: var(--sp-2); padding-inline: var(--sp-1); white-space: pre; }
  .smp-line.is-match { background: var(--accent-soft); }
  .smp-ln { color: var(--text-dim); min-inline-size: 36px; text-align: end; user-select: none; }
  .smp-code { color: var(--text); overflow: hidden; text-overflow: ellipsis; }
  .smp-hl { background: var(--warning-soft); color: var(--text); border-radius: var(--radius-s); }
</style>
