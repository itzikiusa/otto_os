<script lang="ts">
  // Interactive Side-by-Side (and Unified) Comparison Pane with syntax coloring,
  // word-diff marks, `↑`/`↓` hunk navigation, clickable per-hunk `>>` (`Revert ⌃⌘→`)
  // buttons, live editable `Current` right pane, and `ℹ Contents are identical` banner.
  import { onDestroy, untrack } from 'svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ensureHljs, escapeHtml, highlightLines, langFromPath } from '../../../lib/hl';
  import { scrollBehavior } from '../../../lib/motion';
  import { plural } from '../../../lib/plural';
  import DiffViewer from '../../../lib/diff/DiffViewer.svelte';
  import { markWords } from '../../../lib/diff/diff-words';
  import {
    applyLeftHunkToRight,
    CompareEditDebouncer,
    computeSideBySideComparison,
  } from './ideCompareEngine';
  import { buildLocalHistoryDiff } from './ideLocalHistoryDiff';

  interface Props {
    filePath: string;
    leftLabel: string;
    rightLabel: string;
    leftText: string;
    rightText: string;
    rightExists?: boolean;
    canEditRight?: boolean;
    onApplyRight?: (nextText: string, reason: string, destPath: string) => void | Promise<void>;
    /** The stacked (phone) sheet: side by side cannot fit, so unified only, no layout toggle. */
    unifiedOnly?: boolean;
  }

  let {
    filePath,
    leftLabel,
    rightLabel,
    leftText,
    rightText,
    rightExists = true,
    canEditRight = true,
    onApplyRight,
    unifiedOnly = false,
  }: Props = $props();

  let chosenMode = $state<'split' | 'unified'>('split');
  const viewMode = $derived<'split' | 'unified'>(unifiedOnly ? 'unified' : chosenMode);
  // Touch devices have no keys to press: no "(F7)" hints in the titles there.
  const coarsePointer = typeof window !== 'undefined' && Boolean(window.matchMedia?.('(pointer: coarse)').matches);
  const kh = (keys: string): string => (coarsePointer ? '' : ` (${keys})`);
  let activeHunkIdx = $state(0);
  let editingRight = $state(false);
  let editDraft = $state('');
  let debouncedEditDraft = $state('');
  let swapped = $state(false);
  let dismissedIdentical = $state(false);
  let hlReady = $state(false);
  let scrollEl = $state<HTMLDivElement | undefined>(undefined);
  let unifiedWrapEl = $state<HTMLDivElement | undefined>(undefined);
  const CMP_VIRTUAL_MIN = 250;
  const CMP_ROW_H = 20;
  const CMP_OVERSCAN = 30;
  let cmpScrollTop = $state(0);
  let cmpViewportH = $state(480);
  let cmpScrollRaf = 0;

  function onCmpScroll(e: Event): void {
    const el = e.currentTarget as HTMLDivElement;
    if (cmpScrollRaf) return;
    cmpScrollRaf = requestAnimationFrame(() => {
      cmpScrollRaf = 0;
      cmpScrollTop = el.scrollTop;
    });
  }

  $effect(() => {
    const el = scrollEl;
    if (!el) return;
    cmpViewportH = el.clientHeight || 480;
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => {
      cmpViewportH = el.clientHeight || 480;
    });
    ro.observe(el);
    return () => ro.disconnect();
  });

  const editDebouncer = new CompareEditDebouncer((text, reason, destPath) => {
    void onApplyRight?.(text, reason, destPath);
  });
  let lastFilePath = untrack(() => filePath);

  $effect(() => {
    if (!editingRight) {
      debouncedEditDraft = editDraft;
      return;
    }
    const next = editDraft;
    const t = setTimeout(() => { debouncedEditDraft = next; }, 160);
    return () => clearTimeout(t);
  });

  $effect(() => {
    void ensureHljs().then(() => {
      hlReady = true;
    });
  });

  // Reset inline edit mode and flush any pending debounced write to the previous file
  // before adopting the new file's content.
  $effect(() => {
    const nextPath = filePath;
    if (nextPath !== lastFilePath) {
      untrack(() => {
        editDebouncer.flush();
        lastFilePath = nextPath;
        editingRight = false;
        editDraft = rightText;
      });
    }
  });

  // Reset identical-banner dismissal when inputs change.
  $effect(() => {
    void leftText;
    void rightText;
    dismissedIdentical = false;
  });

  // Keep inline editor draft synced when external rightText changes while not typing.
  $effect(() => {
    if (!editingRight) editDraft = rightText;
  });

  onDestroy(() => {
    if (cmpScrollRaf) cancelAnimationFrame(cmpScrollRaf);
    editDebouncer.flush();
  });

  const effectiveRight = $derived(editingRight ? debouncedEditDraft : rightText);
  const shownLeftText = $derived(swapped ? effectiveRight : leftText);
  const shownRightText = $derived(swapped ? leftText : effectiveRight);
  const shownLeftLabel = $derived(swapped ? rightLabel : leftLabel);
  const shownRightLabel = $derived(swapped ? leftLabel : rightLabel);
  const canWriteRight = $derived(canEditRight && !swapped);
  const cmp = $derived(computeSideBySideComparison(shownLeftText, shownRightText));
  const lang = $derived.by(() => {
    void hlReady;
    return langFromPath(filePath);
  });
  const leftHl = $derived.by(() => {
    void hlReady;
    if (editingRight || viewMode !== 'split') return [];
    return highlightLines(shownLeftText.replace(/\r\n/g, '\n'), lang);
  });
  const rightHl = $derived.by(() => {
    void hlReady;
    if (editingRight || viewMode !== 'split') return [];
    return highlightLines(shownRightText.replace(/\r\n/g, '\n'), lang);
  });

  const cmpWindow = $derived.by(() => {
    const rows = cmp.rows;
    const total = rows.length;
    if (total <= CMP_VIRTUAL_MIN) {
      return { virtual: false, start: 0, end: total, topPx: 0, bottomPx: 0 };
    }
    const viewH = Math.max(cmpViewportH, 240);
    const maxTop = Math.max(0, total * CMP_ROW_H - viewH);
    const top = Math.max(0, Math.min(cmpScrollTop, maxTop));
    const start = Math.max(0, Math.floor(top / CMP_ROW_H) - CMP_OVERSCAN);
    const end = Math.min(total, Math.ceil((top + viewH) / CMP_ROW_H) + CMP_OVERSCAN);
    return {
      virtual: true,
      start,
      end,
      topPx: start * CMP_ROW_H,
      bottomPx: Math.max(0, (total - end) * CMP_ROW_H),
    };
  });

  // Memoize word-diff HTML spans per (cmp, leftHl, rightHl) and only compute for the
  // currently visible window so hunk navigation & scrolling never recompute untouched rows.
  let rowHtmlCacheKey: { cmp: typeof cmp; leftHl: readonly string[]; rightHl: readonly string[] } | null = null;
  let rowHtmlCache = new Map<number, { lHtml: string; rHtml: string }>();

  const renderedRows = $derived.by(() => {
    const curCmp = cmp;
    const lHl = leftHl;
    const rHl = rightHl;
    if (!rowHtmlCacheKey || rowHtmlCacheKey.cmp !== curCmp || rowHtmlCacheKey.leftHl !== lHl || rowHtmlCacheKey.rightHl !== rHl) {
      rowHtmlCacheKey = { cmp: curCmp, leftHl: lHl, rightHl: rHl };
      rowHtmlCache = new Map();
    }
    const { start, end } = cmpWindow;
    const out: Array<{ row: (typeof curCmp.rows)[number]; lHtml: string; rHtml: string }> = [];
    for (let i = start; i < end; i++) {
      const row = curCmp.rows[i];
      let cached = rowHtmlCache.get(row.index);
      if (!cached) {
        cached = {
          lHtml: row.leftLineNo !== null ? markWords(lHl[row.leftLineNo - 1] ?? escapeHtml(row.leftText ?? ''), row.leftWords) : '',
          rHtml: row.rightLineNo !== null ? markWords(rHl[row.rightLineNo - 1] ?? escapeHtml(row.rightText ?? ''), row.rightWords) : '',
        };
        rowHtmlCache.set(row.index, cached);
      }
      out.push({ row, lHtml: cached.lHtml, rHtml: cached.rHtml });
    }
    return out;
  });

  const unifiedDiff = $derived.by(() => {
    if (viewMode !== 'unified') return null;
    return buildLocalHistoryDiff(filePath, shownRightText, shownLeftText, true);
  });

  $effect(() => {
    if (activeHunkIdx >= cmp.hunks.length) {
      activeHunkIdx = Math.max(0, cmp.hunks.length - 1);
    }
  });

  function scrollToHunk(idx: number): void {
    if (cmp.hunks.length === 0) return;
    const clamped = ((idx % cmp.hunks.length) + cmp.hunks.length) % cmp.hunks.length;
    activeHunkIdx = clamped;
    if (viewMode === 'unified') {
      const headers = unifiedWrapEl?.querySelectorAll<HTMLElement>('.hunk-header');
      const target = headers?.[clamped] ?? headers?.[0];
      target?.scrollIntoView({ block: 'center', behavior: scrollBehavior() });
      return;
    }
    const el = scrollEl?.querySelector<HTMLElement>(`[data-hunk-start="${clamped}"]`);
    if (el) {
      el.scrollIntoView({ block: 'center', behavior: scrollBehavior() });
      return;
    }
    if (scrollEl) {
      const rowPos = cmp.rows.findIndex((r) => r.isHunkStart && r.hunkIndex === clamped);
      if (rowPos >= 0) {
        const targetTop = Math.max(0, rowPos * CMP_ROW_H - Math.floor(cmpViewportH / 2));
        scrollEl.scrollTo({ top: targetTop, behavior: scrollBehavior() });
        cmpScrollTop = targetTop;
      }
    }
  }

  function revertHunk(idx: number): void {
    if (!canWriteRight || !onApplyRight) return;
    editDebouncer.cancel();
    const curRight = editingRight ? editDraft : rightText;
    const pre = editingRight && editDraft !== debouncedEditDraft ? undefined : cmp;
    const next = applyLeftHunkToRight(leftText, curRight, idx, pre);
    if (editingRight) {
      editDraft = next;
      debouncedEditDraft = next;
    }
    void onApplyRight(next, `Applied hunk ${idx + 1}`, filePath);
  }

  function revertAllHunks(): void {
    if (!canWriteRight || !onApplyRight) return;
    editDebouncer.cancel();
    const next = leftText.replace(/\r\n/g, '\n');
    if (editingRight) {
      editDraft = next;
      debouncedEditDraft = next;
    }
    void onApplyRight(next, 'Applied all differences', filePath);
  }

  function onDraftInput(next: string): void {
    const destPath = filePath;
    editDraft = next;
    if (!canEditRight || !onApplyRight) return;
    editDebouncer.schedule(destPath, next);
  }

  function toggleEditRight(): void {
    if (editingRight) {
      editDebouncer.flush();
    } else {
      editDraft = rightText;
    }
    editingRight = !editingRight;
  }

  function onPaneKeydown(e: KeyboardEvent): void {
    if (e.ctrlKey && e.metaKey && e.key === 'ArrowRight') {
      e.preventDefault();
      if (cmp.hunks.length > 0) revertHunk(activeHunkIdx);
    } else if (!editingRight && e.key === 'F7') {
      e.preventDefault();
      scrollToHunk(e.shiftKey ? activeHunkIdx - 1 : activeHunkIdx + 1);
    }
  }
</script>

<svelte:window onkeydown={onPaneKeydown} />

<div class="cmp-pane" role="region" aria-label="File comparison" data-testid="ide-compare-diff-pane">
  <header class="cmp-toolbar">
    <button
      type="button"
      class="cmp-icon-btn"
      aria-label="Previous difference"
      title={`Previous difference${kh('⇧F7')}`}
      disabled={cmp.hunks.length === 0}
      onclick={() => scrollToHunk(activeHunkIdx - 1)}
      data-testid="ide-compare-prev-diff"
    >
      <Icon name="arrowUp" size={12} />
    </button>
    <button
      type="button"
      class="cmp-icon-btn"
      aria-label="Next difference"
      title={`Next difference${kh('F7')}`}
      disabled={cmp.hunks.length === 0}
      onclick={() => scrollToHunk(activeHunkIdx + 1)}
      data-testid="ide-compare-next-diff"
    >
      <Icon name="arrowDown" size={12} />
    </button>

    <span class="cmp-diff-count mono" data-testid="ide-compare-diff-count">
      {cmp.hunks.length === 0 ? 'No differences' : plural(cmp.hunks.length, 'difference')}
    </span>

    {#if canWriteRight && cmp.hunks.length > 0}
      <button
        type="button"
        class="btn small ghost cmp-bar-btn"
        title="Apply all changes from the left pane into Current"
        onclick={revertAllHunks}
        data-testid="ide-compare-accept-all"
      >
        <Icon name="chevronRight" size={12} noflip />
        <span>Accept all ({cmp.hunks.length})</span>
      </button>
    {/if}

    <span class="grow"></span>

    <button
      type="button"
      class="cmp-icon-btn"
      aria-label="Copy left pane content"
      title={`Copy ${shownLeftLabel}`}
      onclick={() => void copyWithToast(shownLeftText, shownLeftLabel)}
      data-testid="ide-compare-copy-left"
    >
      <Icon name="copy" size={12} />
    </button>
    <button
      type="button"
      class="cmp-icon-btn"
      class:is-on={swapped}
      aria-pressed={swapped}
      aria-label="Swap left and right sides"
      title={swapped ? 'Restore original left/right order' : 'Swap left and right sides'}
      onclick={() => {
        if (!swapped && editingRight) toggleEditRight();
        swapped = !swapped;
      }}
      data-testid="ide-compare-swap"
    >
      <Icon name="swap" size={12} />
    </button>

    {#if canWriteRight && viewMode === 'split'}
      <button
        type="button"
        class="btn small ghost cmp-bar-btn"
        class:active-pill={editingRight}
        aria-pressed={editingRight}
        title="Edit Current file inline while comparing"
        onclick={toggleEditRight}
        data-testid="ide-compare-edit-toggle"
      >
        <Icon name="edit" size={12} />
        <span>{editingRight ? 'Done editing' : 'Edit Current'}</span>
      </button>
    {/if}

    {#if !unifiedOnly}
    <div class="segmented cmp-seg" role="group" aria-label="Diff layout">
      <button
        type="button"
        class:active={viewMode === 'split'}
        aria-pressed={viewMode === 'split'}
        onclick={() => (chosenMode = 'split')}
        data-testid="ide-compare-mode-split"
      >Side-by-side</button>
      <button
        type="button"
        class:active={viewMode === 'unified'}
        aria-pressed={viewMode === 'unified'}
        onclick={() => (chosenMode = 'unified')}
        data-testid="ide-compare-mode-unified"
      >Unified</button>
    </div>
    {/if}
  </header>

  {#if cmp.identical && rightExists && !dismissedIdentical}
    <div class="cmp-identical-banner" data-testid="ide-compare-identical-banner">
      <Icon name="info" size={13} />
      <span>Contents are identical</span>
      <span class="grow"></span>
      <button
        type="button"
        class="cmp-icon-btn"
        aria-label="Dismiss identical notice"
        title="Dismiss"
        onclick={() => (dismissedIdentical = true)}
      >
        <Icon name="x" size={12} />
      </button>
    </div>
  {/if}

  {#if viewMode === 'unified' && unifiedDiff}
    <div class="cmp-unified-wrap" bind:this={unifiedWrapEl}>
      <DiffViewer diff={unifiedDiff} stateKey={`cmp-u:${filePath}:${cmp.hunks.length}:${swapped ? 's' : 'n'}`} />
    </div>
  {:else}
    <div class="cmp-col-heads" dir="ltr">
      <div class="cmp-col-head ellipsis" title={shownLeftLabel}>
        <Icon name="clock" size={12} />
        <span class="mono ellipsis">{shownLeftLabel}</span>
      </div>
      <div class="cmp-mid-head" aria-hidden="true"></div>
      <div class="cmp-col-head ellipsis" title={shownRightLabel}>
        <Icon name="file" size={12} />
        <span class="mono ellipsis">{shownRightLabel}</span>
        {#if !swapped && !rightExists}
          <span class="cmp-del-tag">Deleted on disk</span>
        {:else if canWriteRight}
          <span class="cmp-edit-hint dim">{editingRight ? 'Editing live' : 'Editable'}</span>
        {/if}
      </div>
    </div>

    {#if editingRight}
      <div class="cmp-live-split" dir="ltr">
        <pre class="cmp-live-left mono">{leftText}</pre>
        <div class="cmp-live-mid">
          {#if cmp.hunks.length > 0}
            <button
              type="button"
              class="cmp-chevron-btn"
              aria-label="Revert active hunk into Current"
              title={`Revert hunk${kh('⌃⌘→')}`}
              onclick={() => revertHunk(activeHunkIdx)}
              data-testid="ide-compare-revert-hunk"
            >&gt;&gt;</button>
          {/if}
        </div>
        <textarea
          class="cmp-live-editor mono"
          dir="ltr"
          spellcheck={false}
          aria-label="Editable current file content"
          value={editDraft}
          oninput={(e) => onDraftInput((e.currentTarget as HTMLTextAreaElement).value)}
          data-testid="ide-compare-current-editor"
        ></textarea>
      </div>
    {:else}
      <div class="cmp-scroll" class:is-virtual={cmpWindow.virtual} bind:this={scrollEl} onscroll={onCmpScroll} dir="ltr">
        {#if cmpWindow.topPx > 0}<div style:block-size="{cmpWindow.topPx}px" aria-hidden="true"></div>{/if}
        {#each renderedRows as { row, lHtml, rHtml } (row.index)}
          <div
            class="cmp-row is-{row.kind}"
            class:is-active-hunk={row.hunkIndex !== null && row.hunkIndex === activeHunkIdx}
            data-hunk-start={row.isHunkStart && row.hunkIndex !== null ? row.hunkIndex : undefined}
          >
            <div class="cmp-cell cmp-left-cell" class:is-empty={row.leftLineNo === null}>
              <span class="cmp-ln mono">{row.leftLineNo ?? ''}</span>
              <span class="cmp-code mono">{@html lHtml}</span>
            </div>

            <div class="cmp-gutter">
              {#if row.isHunkStart && row.hunkIndex !== null && canWriteRight}
                {@const hIdx = row.hunkIndex}
                <button
                  type="button"
                  class="cmp-chevron-btn"
                  aria-label="Revert hunk {hIdx + 1} into Current"
                  title={`Revert${kh('⌃⌘→')}`}
                  onclick={() => {
                    activeHunkIdx = hIdx;
                    revertHunk(hIdx);
                  }}
                  data-testid="ide-compare-revert-hunk"
                >&gt;&gt;</button>
              {/if}
            </div>

            <div class="cmp-cell cmp-right-cell" class:is-empty={row.rightLineNo === null}>
              <span class="cmp-ln mono">{row.rightLineNo ?? ''}</span>
              <span class="cmp-code mono">{@html rHtml}</span>
            </div>
          </div>
        {/each}
        {#if cmpWindow.bottomPx > 0}<div style:block-size="{cmpWindow.bottomPx}px" aria-hidden="true"></div>{/if}
      </div>
    {/if}
  {/if}
</div>

<style>
  .cmp-pane { display: flex; flex-direction: column; flex: 1; min-block-size: 0; min-inline-size: 0; overflow: hidden; background: var(--surface); }
  .cmp-toolbar {
    display: flex; align-items: center; gap: 6px;
    block-size: 32px; min-block-size: 32px; max-block-size: 32px;
    padding-inline: 10px; border-block-end: 1px solid var(--border);
    background: var(--surface); flex-shrink: 0;
  }
  .cmp-icon-btn {
    display: inline-flex; align-items: center; justify-content: center;
    inline-size: 22px; block-size: 22px; border: 0; border-radius: var(--radius-s);
    background: transparent; color: var(--text-dim); cursor: pointer; flex-shrink: 0;
  }
  .cmp-icon-btn:hover:not(:disabled) { background: var(--hover); color: var(--text); }
  .cmp-icon-btn.is-on { background: var(--accent-soft); color: var(--accent-text); }
  .cmp-icon-btn:disabled { opacity: var(--disabled-opacity); cursor: default; }
  .cmp-diff-count { font-size: var(--fs-xs); font-weight: 600; color: var(--text); padding-inline: 4px; }
  .cmp-bar-btn { block-size: 22px; padding-block: 0; }
  .cmp-bar-btn.active-pill { background: var(--accent-soft); color: var(--accent-text); }
  .cmp-seg button { block-size: 22px; padding-inline: 8px; font-size: var(--fs-xs); }
  .cmp-identical-banner {
    display: flex; align-items: center; gap: 8px;
    block-size: 28px; min-block-size: 28px; padding-inline: 12px;
    background: var(--info-soft); color: var(--info);
    border-block-end: 1px solid var(--border); font-size: var(--fs-xs); font-weight: 500; flex-shrink: 0;
  }
  .cmp-col-heads {
    display: grid; grid-template-columns: minmax(0, 1fr) 28px minmax(0, 1fr);
    block-size: 26px; min-block-size: 26px;
    border-block-end: 1px solid var(--border); background: var(--surface-2); flex-shrink: 0;
  }
  .cmp-col-head { display: flex; align-items: center; gap: 6px; padding-inline: 10px; font-size: var(--fs-xs); font-weight: 600; color: var(--text); min-inline-size: 0; }
  .cmp-mid-head { border-inline: 1px solid var(--border); background: var(--surface-2); }
  .cmp-del-tag { margin-inline-start: auto; font-size: var(--fs-xs); color: var(--danger); font-weight: 500; }
  .cmp-edit-hint { margin-inline-start: auto; font-size: var(--fs-xs); font-weight: 400; }
  .cmp-unified-wrap { flex: 1; min-block-size: 0; overflow: auto; }
  .cmp-scroll { flex: 1; min-block-size: 0; overflow: auto; font-size: var(--fs-xs); line-height: 1.45; }
  .cmp-row { display: grid; grid-template-columns: minmax(0, 1fr) 28px minmax(0, 1fr); min-block-size: 20px; }
  .cmp-scroll.is-virtual .cmp-row { block-size: 20px; overflow: hidden; }
  .cmp-cell { display: flex; align-items: flex-start; min-inline-size: 0; overflow-x: auto; scrollbar-width: none; }
  .cmp-cell::-webkit-scrollbar { display: none; }
  .cmp-cell.is-empty { background: var(--surface-2); opacity: 0.55; }
  .cmp-ln { inline-size: 40px; padding-inline: 6px; text-align: end; color: var(--text-dim); user-select: none; flex-shrink: 0; }
  .cmp-code { flex: 1; padding-inline: 6px 10px; white-space: pre; color: var(--text); }
  .cmp-row.is-modify .cmp-left-cell { background: var(--info-soft); }
  .cmp-row.is-modify .cmp-right-cell { background: var(--accent-soft); }
  .cmp-row.is-delete .cmp-left-cell { background: var(--danger-soft); }
  .cmp-row.is-add .cmp-right-cell { background: var(--success-soft); }
  .cmp-code :global(.dw) { background: var(--warning-soft); border-radius: 2px; font-weight: 600; }
  .cmp-gutter {
    display: flex; align-items: center; justify-content: center;
    border-inline: 1px solid var(--border); background: var(--surface-2);
  }
  .cmp-chevron-btn {
    display: inline-flex; align-items: center; justify-content: center;
    inline-size: 24px; block-size: 18px; padding: 0; border: 1px solid var(--border);
    border-radius: var(--radius-s); background: var(--surface); color: var(--accent-text);
    font-family: var(--font-mono); font-size: var(--fs-xs); font-weight: 600; cursor: pointer;
  }
  .cmp-chevron-btn:hover { background: var(--accent-soft); border-color: var(--accent-text); }
  .cmp-live-split { display: grid; grid-template-columns: minmax(0, 1fr) 28px minmax(0, 1fr); flex: 1; min-block-size: 0; overflow: hidden; }
  .cmp-live-left { margin: 0; padding: 8px 10px; overflow: auto; font-size: var(--fs-xs); line-height: 1.45; background: var(--surface-2); color: var(--text); }
  .cmp-live-mid { display: flex; align-items: flex-start; justify-content: center; padding-block-start: 8px; border-inline: 1px solid var(--border); background: var(--surface-2); }
  .cmp-live-editor {
    margin: 0; padding: 8px 10px; border: 0; resize: none;
    overflow: auto; font-size: var(--fs-xs); line-height: 1.45;
    background: var(--surface); color: var(--text);
  }
  .cmp-live-editor:focus-visible { outline: none; box-shadow: inset 0 0 0 1px var(--accent-text); }
</style>
