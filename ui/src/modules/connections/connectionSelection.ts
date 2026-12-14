import { tick } from 'svelte';
import { viewport } from '../../lib/stores/viewport.svelte';
import { resyncViewportFit } from '../../lib/viewportFit';
import type { ListItem } from './connectionRows';

export function rowActivation(selectRow: (id: string) => void, open: (item: ListItem) => void) {
  // Native counts can restart on a child span or continue on an adjacent
  // row. Pair clicks only on the same saved target, clearing on other input.
  let firstClick: { id: string; time: number; x: number; y: number } | null = null;
  function activateRow(item: ListItem, e: MouseEvent): void {
    const prev = firstClick;
    const elapsed = prev ? e.timeStamp - prev.time : -1;
    if (!viewport.isDesktop || e.detail === 0 || (prev?.id === item.id &&
        (e.detail === 2 || (elapsed >= 0 && elapsed <= 420 &&
          Math.hypot(e.clientX - prev.x, e.clientY - prev.y) <= 5)))) {
      open(item);
      return;
    }
    selectRow(item.id);
    firstClick = { id: item.id, time: e.timeStamp, x: e.clientX, y: e.clientY };
  }
  function clearOutsideRow(e: PointerEvent) {
    if (!(e.target instanceof Element && e.target.closest('.conn-row .tr-main'))) firstClick = null;
  }
  return { activateRow, clearOutsideRow, reset: () => { firstClick = null; } };
}

export const searchOptionId = (id: string): string => `conn-search-opt-${id}`;

// WebKit can deliver a pending resize after Back mounts the list. Let it
// settle before focusing, so viewportFit sees the new keyboard-free height
// and doesn't scroll back up to the input as if a keyboard had opened.
export function restoreSearchPreview(list: HTMLElement, body: HTMLElement, selected: () => string | null) {
  const frame = requestAnimationFrame(() => {
    const id = selected();
    if (!id || !list.isConnected || (document.activeElement !== document.body &&
        document.activeElement?.id !== 'app-content')) return;
    resyncViewportFit();
    body.querySelector<HTMLInputElement>('.conn-search-field input')?.focus({ preventScroll: true });
    void scrollSearchRowIntoView(list, id);
  });
  return () => cancelAnimationFrame(frame);
}

export async function scrollSearchRowIntoView(listEl: HTMLElement | null, id: string): Promise<void> {
  await tick();
  const escaped =
    typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
      ? CSS.escape(id)
      : id.replace(/["\\]/g, '\\$&');
  listEl?.querySelector<HTMLElement>(`.conn-row[data-connection-id="${escaped}"]`)?.scrollIntoView?.({ block: 'nearest' });
}
