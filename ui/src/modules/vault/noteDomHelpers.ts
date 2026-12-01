// DOM helpers for NoteView: scroll-ratio capture/restore across Edit ↔ Read
// mode switches and first-match highlight + scroll for full-text search hits.
import { scrollBehavior } from '../../lib/motion';
import { computeScrollRatio, targetScrollTop } from './vaultNavigation';

/** Capture current scroll ratio (`[0, 1]`) from the active editor or reading pane. */
export function captureNoteScrollRatio(
  mode: 'read' | 'edit' | 'split',
  readEl: HTMLElement | undefined,
  editorHost: HTMLElement | undefined,
): number | null {
  const scroller = mode === 'read' ? readEl : editorHost?.querySelector<HTMLElement>('.cm-scroller') ?? readEl;
  if (!scroller || scroller.scrollHeight <= scroller.clientHeight) return null;
  return computeScrollRatio(scroller.scrollTop, scroller.scrollHeight, scroller.clientHeight);
}

/** Restore a previously captured scroll ratio on the destination pane once laid out. */
export function restoreNoteScrollRatio(
  ratio: number,
  mode: 'read' | 'edit' | 'split',
  readEl: HTMLElement | undefined,
  editorHost: HTMLElement | undefined,
): void {
  requestAnimationFrame(() => {
    const scroller = mode === 'read' ? readEl : editorHost?.querySelector<HTMLElement>('.cm-scroller') ?? readEl;
    if (!scroller) return;
    scroller.scrollTop = targetScrollTop(ratio, scroller.scrollHeight, scroller.clientHeight);
  });
}

/** Highlight and scroll to the first case-insensitive occurrence of `term` inside `root`. */
export function highlightAndScrollFirstMatch(root: HTMLElement, term: string): boolean {
  const needle = term.trim();
  if (!needle) return false;
  // Remove any previous search highlight marks first.
  for (const prev of Array.from(root.querySelectorAll('mark.vault-search-hit'))) {
    const parent = prev.parentNode;
    if (!parent) continue;
    parent.replaceChild(document.createTextNode(prev.textContent ?? ''), prev);
    parent.normalize();
  }
  const lower = needle.toLowerCase();
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const text = node.textContent ?? '';
    const idx = text.toLowerCase().indexOf(lower);
    if (idx < 0) continue;
    const parent = node.parentElement;
    if (!parent || parent.closest('script, style')) continue;
    const range = document.createRange();
    range.setStart(node, idx);
    range.setEnd(node, idx + needle.length);
    const mark = document.createElement('mark');
    mark.className = 'vault-search-hit';
    try {
      range.surroundContents(mark);
    } catch {
      return false;
    }
    mark.scrollIntoView({ behavior: scrollBehavior(), block: 'center' });
    return true;
  }
  return false;
}
