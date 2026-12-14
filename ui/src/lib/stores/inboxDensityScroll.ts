import { tick } from 'svelte';
import { findScroller } from '../listWindow.svelte';

// When another window applies the preference, keep the same visible row at
// the same position. Use the actual post-update delta so native scroll
// anchoring isn't applied twice. No persistent DOM references or listeners
// per row, and no measurements during ordinary scrolling.
function anchors() {
  const found = new Map<HTMLElement, { row: HTMLElement; offset: number }>();
  // Prefer the focused or selected row. A partly visible first row may
  // disappear above the viewport as its padding shrinks.
  const rows = [
    ...document.querySelectorAll<HTMLElement>('[data-inbox-density]:focus-within'),
    ...document.querySelectorAll<HTMLElement>('[data-inbox-density].selected'),
    ...document.querySelectorAll<HTMLElement>('[data-inbox-density]'),
  ];
  for (const row of rows) {
    const box = row.getBoundingClientRect();
    if (!box.height || box.bottom <= 0 || box.top >= innerHeight) continue;
    const pane = findScroller(row);
    if (!pane || !pane.scrollTop || found.has(pane)) continue;
    const bounds = pane.getBoundingClientRect();
    if (box.top >= bounds.top && box.top < bounds.bottom) {
      found.set(pane, { row, offset: box.top - bounds.top });
    }
  }
  return found;
}

export function withInboxAnchors(change: () => void, current: () => boolean): void {
  const visible = anchors();
  change();
  if (!visible.size) return;
  void tick().then(() => {
    if (!current()) return;
    for (const [pane, { row, offset }] of visible) {
      if (!row.isConnected || !pane.contains(row)) continue;
      pane.scrollTop += row.getBoundingClientRect().top - pane.getBoundingClientRect().top - offset;
    }
  });
}
