// `use:rowMenu` — the keyboard and touch way into a row's right-click menu.
//
// Many rows/tree nodes open their actions with `oncontextmenu` only, which a
// keyboard user (no secondary click) and a touch screen (no right button)
// can't reach. This action adds the two standard paths and routes BOTH into
// the element's existing `oncontextmenu` handler by dispatching a synthetic
// `contextmenu` event on it — so the handler (usually `ctxMenu.show(e, …)`)
// stays the single source of the menu:
//
//   • keyboard — the ContextMenu ("Menu") key or ⇧F10 while focus is on the
//     element or any non-editable control inside it (a column header's sort
//     button, a row's link) — a text field keeps the chord for its own menu.
//     The nearest host wins (stopPropagation). The menu opens under the
//     element's start edge, as for a ⋯ button.
//   • touch / pen — a long press (500 ms, < 10 px of movement). The click
//     that ends the press is swallowed so the row doesn't also open.
//
// Platforms whose long press already fires a native `contextmenu` (Android)
// keep theirs; the synthetic one is only sent when none arrived. On touch the
// host is not text-selectable (app.css `[data-row-menu]`): Android Chrome
// otherwise selected the word under the finger along with the menu.
//
//   <tr tabindex="0" onclick={open} oncontextmenu={(e) => menu(e, row)} use:rowMenu>

const LONG_PRESS_MS = 500;
const SLOP_PX = 10;

/** Is this keydown the platform's "open the context menu" chord? */
export function isMenuKey(e: Pick<KeyboardEvent, 'key' | 'shiftKey' | 'metaKey' | 'ctrlKey' | 'altKey'>): boolean {
  if (e.metaKey || e.ctrlKey || e.altKey) return false;
  return e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey);
}

/** Where a keyboard-opened menu goes: the element's start edge, just below
 *  its top line (mirrored in RTL). */
export function keyboardMenuPoint(rect: { left: number; right: number; top: number; bottom: number }, rtl: boolean): { x: number; y: number } {
  return { x: Math.round(rtl ? rect.right - 8 : rect.left + 8), y: Math.round(Math.min(rect.bottom, rect.top + 24)) };
}

const EDITABLE = 'input, textarea, select, [contenteditable]:not([contenteditable="false"])';

/** Does a menu chord on `target` belong to the row menu on `node`? The host
 *  itself, or any descendant that is not an editable field. */
export function ownsMenuKey(
  node: { contains(other: unknown): boolean },
  target: { closest?(sel: string): unknown } | null,
): boolean {
  if (!target) return false;
  if ((target as unknown) === node) return true;
  if (!node.contains(target)) return false;
  return !target.closest?.(EDITABLE);
}

function fire(node: HTMLElement, x: number, y: number): void {
  node.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 2 }));
}

let activeCount = 0;
let timer: ReturnType<typeof setTimeout> | null = null;
let start: { x: number; y: number; pointerId: number } | null = null;
let activeNode: HTMLElement | null = null;
let nativeSeen = false;
let swallowNode: HTMLElement | null = null;

function cancelPress(): void {
  if (timer) clearTimeout(timer);
  timer = null;
  start = null;
  activeNode = null;
}

function onDocKeydown(e: KeyboardEvent): void {
  if (!isMenuKey(e)) return;
  const target = e.target instanceof Element ? e.target : null;
  const host = target?.closest<HTMLElement>('[data-row-menu]') ?? null;
  if (!host || !ownsMenuKey(host, target)) return;
  e.preventDefault();
  e.stopPropagation();
  const rtl = getComputedStyle(host).direction === 'rtl';
  const p = keyboardMenuPoint(host.getBoundingClientRect(), rtl);
  fire(host, p.x, p.y);
}

function onDocPointerDown(e: PointerEvent): void {
  if (e.pointerType === 'mouse' || !e.isPrimary) return;
  cancelPress();
  swallowNode = null;
  const host = e.target instanceof Element ? e.target.closest<HTMLElement>('[data-row-menu]') : null;
  if (!host) return;
  activeNode = host;
  nativeSeen = false;
  start = { x: e.clientX, y: e.clientY, pointerId: e.pointerId };
  timer = setTimeout(() => {
    timer = null;
    if (!start || !activeNode || nativeSeen) return;
    const node = activeNode;
    const pos = start;
    swallowNode = node;
    start = null;
    activeNode = null;
    fire(node, pos.x, pos.y);
  }, LONG_PRESS_MS);
}

function onDocPointerMove(e: PointerEvent): void {
  // WebKit may deliver a mouse move from an earlier tap while the finger
  // stays still. Only the pointer that started this hold can release it.
  if (start && e.pointerId === start.pointerId && Math.hypot(e.clientX - start.x, e.clientY - start.y) > SLOP_PX) cancelPress();
}

function onDocPointerEnd(e: PointerEvent): void {
  if (start?.pointerId === e.pointerId) cancelPress();
}

function onDocNativeMenu(e: Event): void {
  // A real (trusted) contextmenu during the press: the platform handles it.
  if (e.isTrusted && timer) {
    nativeSeen = true;
    cancelPress();
  }
}

function onDocClickCapture(e: MouseEvent): void {
  if (!swallowNode) return;
  const target = e.target instanceof Node ? e.target : null;
  const hit = !!target && swallowNode.contains(target);
  swallowNode = null;
  if (!hit) return;
  e.preventDefault();
  e.stopPropagation();
}

function installDelegated(): void {
  if (typeof document === 'undefined') return;
  document.addEventListener('keydown', onDocKeydown);
  document.addEventListener('pointerdown', onDocPointerDown);
  document.addEventListener('pointermove', onDocPointerMove);
  document.addEventListener('pointerup', onDocPointerEnd);
  document.addEventListener('pointercancel', onDocPointerEnd);
  document.addEventListener('contextmenu', onDocNativeMenu, true);
  document.addEventListener('click', onDocClickCapture, true);
}

function uninstallDelegated(): void {
  if (typeof document === 'undefined') return;
  document.removeEventListener('keydown', onDocKeydown);
  document.removeEventListener('pointerdown', onDocPointerDown);
  document.removeEventListener('pointermove', onDocPointerMove);
  document.removeEventListener('pointerup', onDocPointerEnd);
  document.removeEventListener('pointercancel', onDocPointerEnd);
  document.removeEventListener('contextmenu', onDocNativeMenu, true);
  document.removeEventListener('click', onDocClickCapture, true);
}

export function rowMenu(node: HTMLElement): { destroy(): void } {
  node.dataset.rowMenu = '';
  if (activeCount === 0) installDelegated();
  activeCount++;
  return {
    destroy() {
      if (activeNode === node) cancelPress();
      if (swallowNode === node) swallowNode = null;
      delete node.dataset.rowMenu;
      activeCount = Math.max(0, activeCount - 1);
      if (activeCount === 0) {
        cancelPress();
        swallowNode = null;
        uninstallDelegated();
      }
    },
  };
}
