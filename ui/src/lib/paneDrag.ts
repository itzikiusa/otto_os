import { rafCoalesce, showDragOverlay } from './dragCursor';

/** Capture one primary pointer. Lost capture, Escape and unmount roll the
 * preview back. Only a real drag followed by pointerup commits a width. */
export function paneDrag(
  e: PointerEvent, invert: boolean, start: number,
  preview: (width: number) => void, finish: (commit: boolean) => void,
): () => void {
  const grip = e.currentTarget as HTMLElement;
  const sign = (getComputedStyle(grip).direction === 'rtl' ? -1 : 1) * (invert ? -1 : 1);
  const moves = rafCoalesce(preview);
  grip.setPointerCapture(e.pointerId);
  e.preventDefault();
  const hide = showDragOverlay();
  const listeners = new AbortController();
  const { signal } = listeners;
  let moved = false;
  function move(ev: PointerEvent): void {
    if (ev.pointerId !== e.pointerId) return;
    moved = true;
    moves.push(start + sign * (ev.clientX - e.clientX));
  }
  function stop(commit: boolean): void {
    if (signal.aborted) return;
    listeners.abort();
    if (grip.hasPointerCapture(e.pointerId)) grip.releasePointerCapture(e.pointerId);
    hide();
    if (commit) moves.flush(); else moves.cancel();
    finish(commit && moved);
  }
  function end(ev: PointerEvent): void {
    if (ev.pointerId === e.pointerId) stop(ev.type === 'pointerup');
  }
  function key(event: KeyboardEvent): void {
    if (event.key !== 'Escape') return;
    event.preventDefault();
    event.stopImmediatePropagation();
    stop(false);
  }
  grip.addEventListener('pointermove', move, { signal });
  grip.addEventListener('pointerup', end, { signal });
  grip.addEventListener('pointercancel', end, { signal });
  grip.addEventListener('lostpointercapture', end, { signal });
  window.addEventListener('keydown', key, { signal, capture: true });
  return () => stop(false);
}
