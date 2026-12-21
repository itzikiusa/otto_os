<script lang="ts">
  import { createRafCoalescer } from '../../../lib/rafCoalesce';
  // Interactive Side-by-Side (and Unified) Comparison Pane with syntax coloring,
  // word-diff marks, `↑`/`↓` hunk navigation, clickable per-hunk `>>` (`Revert ⌃⌘→`)
  // buttons, live editable `Current` right pane, and `ℹ Contents are identical` banner.
  import { onDestroy, untrack } from 'svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { ensureHljs, escapeHtml, highlightLines, langFromPath } from '../../../lib/hl';
  import { scrollBehavior } from '../../../lib/motion';
  import { plural } from '../../../lib/plural';
  import DiffViewer from '../../../lib/diff/DiffViewer.svelte';
  import { markWords } from '../../../lib/diff/diff-words';
  import {
    applyLeftHunkToRight,
    computeSideBySideComparison,
  } from './ideCompareEngine';
  import { threeWayMergeLines } from '../store/ideConflictMerge';
  import { buildLocalHistoryDiff } from './ideLocalHistoryDiff';

  interface Props {
    filePath: string;
    leftLabel: string;
    rightLabel: string;
    leftText: string;
    rightText: string;
    baseText?: string | null;
    baseLabel?: string | null;
    rightExists?: boolean;
    canEditRight?: boolean;
    onApplyRight?: (nextText: string, reason: string, destPath: string) => boolean | void | Promise<boolean | void>;
    onUnsavedChange?: (dirty: boolean) => void;
    /** The stacked (phone) sheet: side by side cannot fit, so unified only, no layout toggle. */
    unifiedOnly?: boolean;
  }

  let {
    filePath,
    leftLabel,
    rightLabel,
    leftText,
    rightText,
    baseText = null,
    baseLabel = null,
    rightExists = true,
    canEditRight = true,
    onApplyRight,
    onUnsavedChange,
    unifiedOnly = false,
  }: Props = $props();

  let basePanelOverride = $state<boolean | null>(null);
  const showBasePanel = $derived(basePanelOverride ?? (baseText != null && rightText !== baseText));
  const threeWay = $derived(
    baseText != null ? threeWayMergeLines(baseText, rightText, leftText, leftLabel) : null,
  );

  let chosenMode = $state<'split' | 'unified'>('split');
  const viewMode = $derived<'split' | 'unified'>(unifiedOnly ? 'unified' : chosenMode);
  const coarsePointer = typeof window !== 'undefined' && Boolean(window.matchMedia?.('(pointer: coarse)').matches);
  const kh = (keys: string): string => (coarsePointer ? '' : ` (${keys})`);
  let activeHunkIdx = $state(0);
  let editingRight = $state(false);
  let editDraft = $state('');
  let debouncedEditDraft = $state('');
  let savingEdit = $state(false);
  let wrapLines = $state(false);
  let swapped = $state(false);
  let dismissedIdentical = $state(false);
  let hlReady = $state(false);
  let scrollEl = $state<HTMLDivElement | undefined>(undefined);
  let unifiedWrapEl = $state<HTMLDivElement | undefined>(undefined);
  let leftHBarEl = $state<HTMLDivElement | undefined>(undefined);
  let rightHBarEl = $state<HTMLDivElement | undefined>(undefined);
  let leftScrollX = $state(0);
  let rightScrollX = $state(0);
  const CMP_VIRTUAL_MIN = 250;
  const CMP_ROW_H = 20;
  const CMP_OVERSCAN = 30;
  let cmpScrollTop = $state(0);
  let cmpViewportH = $state(480);
  let cmpScrollRaf = 0;

  const hasUnsavedEdit = $derived(editingRight && editDraft !== rightText);

  $effect(() => {
    onUnsavedChange?.(hasUnsavedEdit);
  });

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
    const scheduleH = createRafCoalescer(() => {
      const next = el.clientHeight || 480;
      if (next !== cmpViewportH) cmpViewportH = next;
    });
    const ro = new ResizeObserver(scheduleH);
    ro.observe(el);
    return () => { scheduleH.cancel(); ro.disconnect(); };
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

  $effect(() => {
    const nextPath = filePath;
    if (nextPath !== lastFilePath) {
      untrack(() => {
        lastFilePath = nextPath;
        editingRight = false;
        editDraft = rightText;
      });
    }
  });

  $effect(() => {
    void leftText;
    void rightText;
    void baseText;
    dismissedIdentical = false;
    basePanelOverride = null;
  });

  $effect(() => {
    if (!editingRight) editDraft = rightText;
  });

  onDestroy(() => {
    if (cmpScrollRaf) cancelAnimationFrame(cmpScrollRaf);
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
    if (wrapLines || total <= CMP_VIRTUAL_MIN) {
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

  const sideContentWidthPx = $derived.by(() => {
    let maxL = 0;
    let maxR = 0;
    for (let i = 0; i < cmp.rows.length; i++) {
      const r = cmp.rows[i];
      if (r.leftText && r.leftText.length > maxL) maxL = r.leftText.length;
      if (r.rightText && r.rightText.length > maxR) maxR = r.rightText.length;
    }
    return { left: Math.max(200, maxL * 7.5 + 64), right: Math.max(200, maxR * 7.5 + 64) };
  });

  function onSideWheel(side: 'left' | 'right', e: WheelEvent): void {
    if (wrapLines || Math.abs(e.deltaX) <= Math.abs(e.deltaY)) return;
    const bar = side === 'left' ? leftHBarEl : rightHBarEl;
    if (!bar) return;
    bar.scrollLeft += e.deltaX;
    if (side === 'left') leftScrollX = bar.scrollLeft;
    else rightScrollX = bar.scrollLeft;
  }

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
    const next = leftText.replace(/\r\n/g, '\n');
    if (editingRight) {
      editDraft = next;
      debouncedEditDraft = next;
    }
    void onApplyRight(next, 'Applied all differences', filePath);
  }

  function onDraftInput(next: string): void {
    editDraft = next;
  }

  async function saveEditedRight(): Promise<void> {
    if (!canEditRight || !onApplyRight || !hasUnsavedEdit || savingEdit) return;
    savingEdit = true;
    try {
      const ok = await onApplyRight(editDraft, 'Saved comparison edits', filePath);
      if (ok !== false) {
        debouncedEditDraft = editDraft;
        editingRight = false;
      }
    } finally {
      savingEdit = false;
    }
  }

  function discardEditedRight(): void {
    editDraft = rightText;
    debouncedEditDraft = rightText;
    editingRight = false;
  }

  function toggleEditRight(): void {
    if (editingRight) {
      if (hasUnsavedEdit) { void saveEditedRight(); return; }
      editingRight = false;
    } else {
      editDraft = rightText;
      debouncedEditDraft = rightText;
      editingRight = true;
    }
  }

  function openToolbarOverflow(e: MouseEvent): void {
    const items: MenuItem[] = [];
    if (canWriteRight && cmp.hunks.length > 0) {
      items.push({ label: `Accept all (${cmp.hunks.length})`, icon: 'chevronRight', action: revertAllHunks });
    }
    items.push(
      { label: `Copy ${shownLeftLabel}`, icon: 'copy', action: () => void copyWithToast(shownLeftText, shownLeftLabel) },
      {
        label: swapped ? 'Restore left/right order' : 'Swap left and right sides',
        icon: 'swap',
        checked: swapped,
        action: () => { if (!swapped && editingRight) editingRight = false; swapped = !swapped; },
      },
    );
    if (viewMode === 'split') {
      items.push({ label: 'Wrap long lines', icon: 'wrap', checked: wrapLines, action: () => (wrapLines = !wrapLines) });
    }
    if (canWriteRight && viewMode === 'split' && !editingRight) {
      items.push({ label: 'Edit Current', icon: 'edit', action: toggleEditRight });
    }
    if (!unifiedOnly) {
      items.push(
        { separator: true },
        { label: 'Side-by-side diff', checked: viewMode === 'split', action: () => (chosenMode = 'split') },
        { label: 'Unified diff', checked: viewMode === 'unified', action: () => (chosenMode = 'unified') },
      );
    }
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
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

    {#if canWriteRight && cmp.hunks.length > 0 && !editingRight}
      <button
        type="button"
        class="btn small ghost cmp-bar-btn cmp-toolbar-secondary"
        title="Apply all changes from the left pane into Current"
        onclick={revertAllHunks}
        data-testid="ide-compare-accept-all"
      >
        <Icon name="chevronRight" size={12} noflip />
        <span>Accept all ({cmp.hunks.length})</span>
      </button>
    {/if}

    <span class="grow"></span>

    {#if editingRight}
      <button
        type="button"
        class="btn small primary cmp-bar-btn"
        disabled={!hasUnsavedEdit || savingEdit}
        onclick={() => void saveEditedRight()}
        data-testid="ide-compare-save-edit"
      >
        {savingEdit ? 'Saving…' : 'Apply & Save'}
      </button>
      <button
        type="button"
        class="btn small ghost cmp-bar-btn"
        disabled={savingEdit}
        onclick={discardEditedRight}
        data-testid="ide-compare-discard-edit"
      >
        {hasUnsavedEdit ? 'Discard' : 'Cancel'}
      </button>
    {/if}

    <div class="cmp-toolbar-secondary">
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
          if (!swapped && editingRight) editingRight = false;
          swapped = !swapped;
        }}
        data-testid="ide-compare-swap"
      >
        <Icon name="swap" size={12} />
      </button>
      {#if viewMode === 'split'}
        <button
          type="button"
          class="cmp-icon-btn"
          class:is-on={wrapLines}
          aria-pressed={wrapLines}
          aria-label="Wrap long lines"
          title="Toggle soft line wrap"
          onclick={() => (wrapLines = !wrapLines)}
          data-testid="ide-compare-wrap-toggle"
        >
          <Icon name="wrap" size={12} />
        </button>
      {/if}

      {#if canWriteRight && viewMode === 'split' && !editingRight}
        <button
          type="button"
          class="btn small ghost cmp-bar-btn"
          title="Edit Current file inline while comparing"
          onclick={toggleEditRight}
          data-testid="ide-compare-edit-toggle"
        >
          <Icon name="edit" size={12} />
          <span>Edit Current</span>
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
    </div>
    <button
      type="button"
      class="cmp-icon-btn cmp-toolbar-overflow"
      aria-label="More comparison actions"
      title="More comparison actions"
      onclick={openToolbarOverflow}
      data-testid="ide-compare-more"
    >
      <Icon name="more" size={12} />
    </button>
  </header>

  {#if baseText != null && threeWay}
    <div class="cmp-base-bar" data-testid="ide-compare-base-section">
      <Icon name="branch" size={12} />
      <span class="cmp-base-title">{baseLabel || 'Last shared revision (base)'}</span>
      <span class="cmp-base-summary">
        {#if threeWay.kind === 'conflict'}
          {plural(threeWay.conflicts.length, 'overlapping conflict')} against base
        {:else}
          Edits don’t overlap base
        {/if}
      </span>
      <span class="grow"></span>
      {#if threeWay.kind === 'clean' && canWriteRight && onApplyRight}
        <button type="button" class="btn small primary cmp-bar-btn" onclick={() => void onApplyRight(threeWay.mergedText, 'Merged non-overlapping edits', filePath)} data-testid="ide-compare-apply-merge">Apply 3-way merge</button>
      {/if}
      <button type="button" class="btn small ghost cmp-bar-btn" aria-expanded={showBasePanel} onclick={() => (basePanelOverride = !showBasePanel)} data-testid="ide-compare-toggle-base">
        {showBasePanel ? 'Hide base' : 'Show base'}
      </button>
    </div>
    {#if showBasePanel}
      <div class="cmp-base-panel" data-testid="ide-compare-base-content">
        {#if threeWay.conflicts.length > 0}
          {#each threeWay.conflicts as hunk, idx (idx)}
            <div class="cmp-base-hunk">
              <div class="cmp-base-hunk-head mono">Base · {hunk.baseStartLine === hunk.baseEndLine ? `line ${hunk.baseStartLine}` : `lines ${hunk.baseStartLine}–${hunk.baseEndLine}`}</div>
              <pre class="cmp-base-pre mono" dir="ltr">{hunk.baseLines.length ? hunk.baseLines.join('\n') : '(empty in base)'}</pre>
            </div>
          {/each}
        {:else}
          <pre class="cmp-base-pre mono" dir="ltr">{baseText}</pre>
        {/if}
      </div>
    {/if}
  {/if}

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
          <span class="cmp-edit-hint dim">{editingRight ? (hasUnsavedEdit ? 'Unsaved draft' : 'Editing (staged)') : 'Editable'}</span>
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
      <div class="cmp-scroll" class:is-virtual={cmpWindow.virtual} class:is-wrap={wrapLines} bind:this={scrollEl} onscroll={onCmpScroll} dir="ltr">
        {#if cmpWindow.topPx > 0}<div style:block-size="{cmpWindow.topPx}px" aria-hidden="true"></div>{/if}
        {#each renderedRows as { row, lHtml, rHtml } (row.index)}
          <div
            class="cmp-row is-{row.kind}"
            class:is-active-hunk={row.hunkIndex !== null && row.hunkIndex === activeHunkIdx}
            data-hunk-start={row.isHunkStart && row.hunkIndex !== null ? row.hunkIndex : undefined}
          >
            <div class="cmp-cell cmp-left-cell" class:is-empty={row.leftLineNo === null} onwheel={(e) => onSideWheel('left', e)}>
              <span class="cmp-ln mono">{row.leftLineNo ?? ''}</span>
              <span class="cmp-code-clip"><span class="cmp-code mono" style:transform={wrapLines ? undefined : `translateX(-${leftScrollX}px)`}>{@html lHtml}</span></span>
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

            <div class="cmp-cell cmp-right-cell" class:is-empty={row.rightLineNo === null} onwheel={(e) => onSideWheel('right', e)}>
              <span class="cmp-ln mono">{row.rightLineNo ?? ''}</span>
              <span class="cmp-code-clip"><span class="cmp-code mono" style:transform={wrapLines ? undefined : `translateX(-${rightScrollX}px)`}>{@html rHtml}</span></span>
            </div>
          </div>
        {/each}
        {#if cmpWindow.bottomPx > 0}<div style:block-size="{cmpWindow.bottomPx}px" aria-hidden="true"></div>{/if}
      </div>
      {#if !wrapLines}
        <div class="cmp-hscroll-row" dir="ltr">
          <div class="cmp-hscroll" bind:this={leftHBarEl} onscroll={(e) => (leftScrollX = (e.currentTarget as HTMLDivElement).scrollLeft)} aria-label="Scroll left side horizontally"><div class="cmp-hscroll-inner" style:inline-size="{sideContentWidthPx.left}px"></div></div>
          <div class="cmp-hscroll-mid" aria-hidden="true"></div>
          <div class="cmp-hscroll" bind:this={rightHBarEl} onscroll={(e) => (rightScrollX = (e.currentTarget as HTMLDivElement).scrollLeft)} aria-label="Scroll right side horizontally"><div class="cmp-hscroll-inner" style:inline-size="{sideContentWidthPx.right}px"></div></div>
        </div>
      {/if}
    {/if}
  {/if}
</div>

<style>
  .cmp-pane { display: flex; flex-direction: column; flex: 1; min-block-size: 0; min-inline-size: 0; overflow: hidden; background: var(--surface); container-type: inline-size; }
  .cmp-toolbar-secondary { display: inline-flex; align-items: center; gap: 6px; }
  .cmp-toolbar-overflow { display: none; }
  @container (max-width: 560px) {
    .cmp-toolbar-secondary { display: none; }
    .cmp-toolbar-overflow { display: inline-flex; }
  }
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
  .cmp-cell { display: flex; align-items: flex-start; min-inline-size: 0; overflow: hidden; }
  .cmp-cell.is-empty { background: var(--surface-2); opacity: 0.55; }
  .cmp-ln { inline-size: 40px; padding-inline: 6px; text-align: end; color: var(--text-dim); user-select: none; flex-shrink: 0; }
  .cmp-code-clip { flex: 1; min-inline-size: 0; overflow: hidden; }
  .cmp-code { display: inline-block; min-inline-size: 100%; padding-inline: 6px 10px; white-space: pre; color: var(--text); }
  .cmp-scroll.is-wrap .cmp-code { display: block; white-space: pre-wrap; overflow-wrap: anywhere; }
  .cmp-hscroll-row { display: grid; grid-template-columns: minmax(0, 1fr) 28px minmax(0, 1fr); border-block-start: 1px solid var(--border); background: var(--surface-2); flex-shrink: 0; }
  .cmp-hscroll { overflow-x: auto; overflow-y: hidden; block-size: 12px; }
  .cmp-hscroll-inner { block-size: 1px; }
  .cmp-hscroll-mid { border-inline: 1px solid var(--border); }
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
  .cmp-base-bar {
    display: flex; align-items: center; gap: 6px; flex-wrap: wrap;
    min-block-size: 28px; padding-block: 4px; padding-inline: 10px;
    background: var(--surface-2); border-block-end: 1px solid var(--border);
    font-size: var(--fs-xs); color: var(--text); flex-shrink: 0;
  }
  .cmp-base-title { font-weight: 600; }
  .cmp-base-summary { color: var(--text-dim); }
  .cmp-base-panel {
    max-block-size: 150px; overflow: auto; flex-shrink: 0;
    padding-block: 6px; padding-inline: 10px;
    background: var(--surface-2); border-block-end: 1px solid var(--border);
  }
  .cmp-base-hunk + .cmp-base-hunk { margin-block-start: 6px; }
  .cmp-base-hunk-head { font-size: var(--fs-xs); color: var(--text-dim); margin-block-end: 2px; }
  .cmp-base-pre {
    margin: 0; padding-block: 4px; padding-inline: 8px;
    background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s);
    font-size: var(--fs-xs); line-height: 1.45; white-space: pre-wrap; color: var(--text);
  }
</style>
