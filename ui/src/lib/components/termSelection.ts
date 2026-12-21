// Local selection in a terminal whose app owns the mouse (Terminal.svelte).
//
// Claude's "full" mouse mode includes 1003 (any-motion): xterm reports every
// pointer MOVE to the app as user input, and xterm clears the selection on
// user input, so an ⌥-drag selection vanished on the first wiggle after the
// drag. While text is selected, a button-less move stays local (the link
// layer on the screen element still sees it first); clicks, keys and the
// wheel still reach the app and end the selection as usual.
//
// A plain drag in such an app goes to the app and selects nothing. The first
// time that happens, one calm pointer to the modifier that selects anyway
// (xterm: ⌥ on macOS, Shift elsewhere); never again.
import type { Terminal } from '@xterm/xterm';
import { isMacPlatform } from '../keys';
import { toasts } from '../toast.svelte';
import {
  StreamingSelectionController,
  reflowSelectionWithWideChars,
  segmentDisplayClusters,
  type SelectionRange,
} from './termSelectionGuard';

export const SELECT_HINT_KEY = 'otto_term_select_hint_shown';

/** Total display cell columns occupied by `text` (2 cells per full-width CJK/emoji glyph). */
export function displayCellSpan(text: string): number {
  let cells = 0;
  for (const cluster of segmentDisplayClusters(text)) {
    cells += cluster.width;
  }
  return Math.max(1, cells);
}

interface GuardState {
  controller: StreamingSelectionController;
  anchorFirstLine: string;
}

const guardStates = new WeakMap<object, GuardState>();

/** Explicitly invalidate any deliberate selection hold (e.g. "Clear selection" action, OT-05.10). */
export function clearGuardedSelection(t: Terminal | null | undefined): void {
  if (!t) return;
  const st = guardStates.get(t);
  if (st) {
    st.controller.clear('reset');
    st.anchorFirstLine = '';
  }
  t.clearSelection?.();
}

export interface PendingSelectionReflow {
  logicalLines: string[];
  range: SelectionRange;
  oldCols: number;
  selectedText: string;
  trigger: 'drag' | 'double_click' | 'triple_click' | 'keyboard';
}

/** Capture logical lines and active selection coordinates BEFORE `term.resize(newCols, newRows)`
 *  so full-width CJK/emoji selections survive column reflow intact (OT-05.22). */
export function captureSelectionForReflow(t: Terminal | null | undefined): PendingSelectionReflow | null {
  if (!t || !t.cols) return null;
  const st = guardStates.get(t);
  const hasNative = !!t.hasSelection?.();
  const snap = st?.controller.snapshot();
  if (!hasNative && !snap?.active) return null;

  const selectedText = hasNative ? t.getSelection() : (snap?.selectedText ?? '');
  if (!selectedText) return null;
  const pos = hasNative ? t.getSelectionPosition?.() : undefined;
  const range: SelectionRange | null = pos
    ? { start: { row: pos.start.y, col: pos.start.x }, end: { row: pos.end.y, col: pos.end.x } }
    : (snap?.range ?? null);
  if (!range) return null;

  const buf = t.buffer?.active;
  if (!buf || !buf.length) return null;

  // Reconstruct logical lines from the xterm buffer (joining soft-wrapped rows).
  const logicalLines: string[] = [];
  for (let i = 0; i < buf.length; i++) {
    const line = buf.getLine(i);
    const text = line ? line.translateToString(true) : '';
    if (line?.isWrapped && logicalLines.length > 0) {
      logicalLines[logicalLines.length - 1] += text;
    } else {
      logicalLines.push(text);
    }
  }
  return {
    logicalLines,
    range,
    oldCols: t.cols,
    selectedText,
    trigger: snap?.trigger ?? 'drag',
  };
}

/** Apply reflowed wide-char-safe selection coordinates AFTER `term.resize(newCols, newRows)` (OT-05.22). */
export function restoreSelectionAfterReflow(
  t: Terminal | null | undefined,
  pending: PendingSelectionReflow | null,
  newCols: number,
): void {
  if (!t || !pending || newCols < 2) return;
  const result = reflowSelectionWithWideChars(
    pending.logicalLines,
    pending.range,
    pending.oldCols,
    newCols,
  );
  const start = result.range.start;
  const end = result.range.end;
  const cellSpan =
    start.row === end.row
      ? Math.max(1, end.col - start.col)
      : Math.max(1, (end.row - start.row) * newCols + (end.col - start.col));
  t.select?.(start.col, start.row, cellSpan);
  const st = guardStates.get(t);
  if (st && result.selectedText) {
    st.controller.setDeliberateSelection(result.range, result.selectedText, pending.trigger);
    st.anchorFirstLine = result.selectedText.split('\n')[0] ?? '';
  }
}

/** Attach mouse-selection and streaming-selection preservation (OT-05.10, OT-05.22) to an opened xterm. */
export function guardSelection(t: Terminal): () => void {
  const screen = t.element?.querySelector<HTMLElement>('.xterm-screen');
  if (!screen) return () => {};
  const streamSel = new StreamingSelectionController();
  const state: GuardState = { controller: streamSel, anchorFirstLine: '' };
  guardStates.set(t, state);

  // Wrap t.clearSelection so any intentional clear (context menu, API) drops
  // the streaming hold immediately instead of reselecting on next write (OT-05.10).
  const origClearSelection = t.clearSelection?.bind(t);
  if (origClearSelection) {
    t.clearSelection = () => {
      streamSel.clear('reset');
      state.anchorFirstLine = '';
      origClearSelection();
    };
  }

  let from: { x: number; y: number } | null = null;
  let dragStart: { x: number; y: number } | null = null;

  const captureDeliberate = (trigger: 'drag' | 'double_click' | 'triple_click'): void => {
    if (!t.hasSelection()) return;
    const pos = t.getSelectionPosition?.();
    const text = t.getSelection();
    if (!text) return;
    const range: SelectionRange = pos
      ? { start: { row: pos.start.y, col: pos.start.x }, end: { row: pos.end.y, col: pos.end.x } }
      : { start: { row: 0, col: 0 }, end: { row: 0, col: displayCellSpan(text) } };
    streamSel.setDeliberateSelection(range, text, trigger);
    state.anchorFirstLine = text.split('\n')[0] ?? '';
  };

  const move = (e: MouseEvent): void => {
    if (!e.buttons && (t.hasSelection() || streamSel.shouldPreserveOnOutput())) e.stopPropagation();
  };
  const down = (e: MouseEvent): void => {
    const plain = e.button === 0 && !e.altKey && !e.shiftKey;
    from = plain && t.modes.mouseTrackingMode !== 'none' ? { x: e.clientX, y: e.clientY } : null;
    dragStart = e.button === 0 ? { x: e.clientX, y: e.clientY } : null;
    if (e.button === 0 && e.detail === 1) {
      streamSel.clear('user_click');
      state.anchorFirstLine = '';
    }
  };
  const up = (e: MouseEvent): void => {
    const start = from;
    const dStart = dragStart;
    from = null;
    dragStart = null;
    if (start && Math.hypot(e.clientX - start.x, e.clientY - start.y) >= 24) selectHintOnce();
    if (e.detail >= 3) captureDeliberate('triple_click');
    else if (e.detail === 2) captureDeliberate('double_click');
    else if (dStart && Math.hypot(e.clientX - dStart.x, e.clientY - dStart.y) >= 6) {
      captureDeliberate('drag');
    }
  };
  const onKey = (e: KeyboardEvent): void => {
    if (e.key === 'Escape' && streamSel.snapshot().active) {
      streamSel.clear('escape');
      state.anchorFirstLine = '';
    }
  };
  const writeDisposable = t.onWriteParsed?.(() => {
    if (!streamSel.shouldPreserveOnOutput()) return;
    let snap = streamSel.snapshot();
    if (!snap.range) return;

    // Detect scrollback eviction by checking whether the anchored text still
    // sits at snap.range.start.row; if displaced upward, shift coordinates so
    // we never restore unrelated text at stale row numbers (OT-05.10).
    const buf = t.buffer?.active;
    const anchor = state.anchorFirstLine;
    if (buf && anchor) {
      const currentRowText = buf.getLine(snap.range.start.row)?.translateToString(true) ?? '';
      if (!currentRowText.includes(anchor)) {
        let foundRow = -1;
        for (let r = Math.min(snap.range.start.row - 1, buf.length - 1); r >= 0; r--) {
          const lineText = buf.getLine(r)?.translateToString(true) ?? '';
          if (lineText.includes(anchor)) {
            foundRow = r;
            break;
          }
        }
        if (foundRow >= 0) {
          const evicted = snap.range.start.row - foundRow;
          snap = streamSel.onOutputStreamed({ appendedLines: evicted, evictedLines: evicted });
        } else {
          snap = streamSel.onOutputStreamed({
            appendedLines: 1,
            evictedLines: snap.range.end.row + 1,
          });
        }
      }
    }

    if (!streamSel.shouldPreserveOnOutput() || !snap.range) return;
    if (!t.hasSelection()) {
      const cellSpan =
        snap.range.start.row === snap.range.end.row && snap.range.end.col > snap.range.start.col
          ? snap.range.end.col - snap.range.start.col
          : displayCellSpan(snap.selectedText);
      t.select?.(snap.range.start.col, snap.range.start.row, cellSpan);
    }
  });
  screen.addEventListener('mousemove', move);
  screen.addEventListener('mousedown', down);
  screen.addEventListener('mouseup', up);
  screen.addEventListener('keydown', onKey);
  return () => {
    writeDisposable?.dispose();
    if (origClearSelection) t.clearSelection = origClearSelection;
    guardStates.delete(t);
    screen.removeEventListener('mousemove', move);
    screen.removeEventListener('mousedown', down);
    screen.removeEventListener('mouseup', up);
    screen.removeEventListener('keydown', onKey);
  };
}

function selectHintOnce(): void {
  try {
    if (localStorage.getItem(SELECT_HINT_KEY) === '1') return;
    localStorage.setItem(SELECT_HINT_KEY, '1');
  } catch {
    return; // no storage → don't nag on every drag
  }
  const mod = isMacPlatform() ? '⌥' : 'Shift';
  toasts.push('info', `Hold ${mod} to select text`, `This app uses the mouse, so a plain drag goes to it. Hold ${mod} while you drag to select, then copy.`, 10000);
}
