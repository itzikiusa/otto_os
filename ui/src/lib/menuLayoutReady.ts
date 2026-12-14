import { ctxMenu, type MenuItem } from './contextmenu.svelte';
import { toasts } from './toast.svelte';

// WebKit can mount a lazy menu before its stylesheet applies. In normal
// document flow it measures below the entire page, so clamping that box
// would move the menu offscreen. Keep the first-frame fast path and bound
// the wait if a stylesheet fails or the trigger goes away during loading.
export function whenMenuPositioned(element: () => HTMLElement | null, place: (el: HTMLElement) => void) {
  let frame = requestAnimationFrame(check);
  const deadline = setTimeout(() => {
    cancelAnimationFrame(frame);
    if (!ctxMenu.open) return;
    ctxMenu.close();
    toasts.warn('Menu unavailable', 'Try opening the menu again.');
  }, 2000);
  function check() {
    const menu = element();
    if (menu?.isConnected && getComputedStyle(menu).position === 'fixed') {
      clearTimeout(deadline);
      place(menu);
    } else {
      frame = requestAnimationFrame(check);
    }
  }
  return () => {
    clearTimeout(deadline);
    cancelAnimationFrame(frame);
  };
}

// In WebKit the first focus request after visibility changes can blur the
// trigger without focusing the field or row. Give that handoff one painted frame,
// never taking focus back from another control or a newer menu.
export function focusMenuTarget(field: HTMLElement | null) {
  if (!field) return;
  const trigger = document.activeElement;
  const seq = ctxMenu.seq;
  field.focus({ preventScroll: true });
  if (document.activeElement === field) return;
  requestAnimationFrame(() => {
    if (!ctxMenu.open || ctxMenu.seq !== seq || !field.isConnected) return;
    if (document.activeElement === document.body || document.activeElement === trigger) {
      field.focus({ preventScroll: true });
    }
  });
}

/** The menu caps at 260px: a long repo / branch / session name ellipsizes,
 *  so hovering a clipped label shows it whole (unclipped rows get none). An
 *  item's own `title` (e.g. why it is disabled) always wins. */
export function titleIfClipped(e: MouseEvent, item: MenuItem): void {
  const row = e.currentTarget as HTMLElement;
  if (item.title) {
    row.title = item.title;
    return;
  }
  const el = row.querySelector<HTMLElement>('.ctx-label');
  if (!el) return;
  row.title = el.scrollWidth > el.clientWidth + 1 ? (el.textContent ?? '') : '';
}

// After keyboard scrolling, WebKit can replay mouseenter and mousemove for
// the new row beneath a stationary pointer. Preserve both focus and flyouts.
// Only mousemove records the point so mouseenter and its paired move both run.
export function menuPointer() {
  let x = NaN, y = NaN;
  const moved = (event: MouseEvent) => event.clientX !== x || event.clientY !== y;
  return {
    moved,
    reset() { x = y = NaN; },
    track(event: MouseEvent) {
      if (!moved(event)) return false;
      x = event.clientX;
      y = event.clientY;
      return true;
    },
  };
}
