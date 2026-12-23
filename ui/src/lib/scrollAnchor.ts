// Keep what the reader is looking at in place while a list above it changes
// (a background refresh put new rows on top). WebKit has no native scroll
// anchoring, so the first row in view is measured before the change and the
// scroller moved by however far that row went. At the very top nothing is
// held: there the newest rows are what the reader came for.

import { tick } from 'svelte';
import { findScroller } from './listWindow.svelte';

/** Run `apply` (a state change that re-renders `root`), holding the first
 *  visible `rowSel` row where it is. Rows must be keyed, so the row's element
 *  survives the change; one that did not is simply not followed. */
export async function holdScroll(
  root: HTMLElement | null | undefined,
  rowSel: string,
  apply: () => void,
): Promise<void> {
  const scroller = root ? (isScroller(root) ? root : findScroller(root)) : null;
  if (!root || !scroller || scroller.scrollTop <= 0) {
    apply();
    return;
  }
  const top = scroller.getBoundingClientRect().top;
  let row: HTMLElement | null = null;
  let before = 0;
  for (const el of root.querySelectorAll<HTMLElement>(rowSel)) {
    const box = el.getBoundingClientRect();
    if (box.bottom > top) {
      row = el;
      before = box.top;
      break;
    }
  }
  // Chromium anchors by itself: switched off for this change, or the row would
  // be moved twice.
  const native = scroller.style.overflowAnchor;
  scroller.style.overflowAnchor = 'none';
  try {
    apply();
    await tick();
    if (row?.isConnected && scroller.isConnected) {
      const moved = row.getBoundingClientRect().top - before;
      if (Math.abs(moved) >= 0.5) scroller.scrollTop += moved;
    }
  } finally {
    scroller.style.overflowAnchor = native;
  }
}

function isScroller(el: HTMLElement): boolean {
  const oy = getComputedStyle(el).overflowY;
  return (oy === 'auto' || oy === 'scroll' || oy === 'overlay') && el.scrollHeight > el.clientHeight;
}
