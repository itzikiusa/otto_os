// Manual window dragging for the Rune desktop shell.
//
// Use native dragging in the overlay title bar. A double-click toggles
// maximize, matching native macOS title-bar behaviour.
//
// The handler can sit on a bare strip OR on a container that holds buttons (the
// mobile top bar): we bail out when the mousedown lands on an interactive
// control, so tabs/buttons/inputs keep working and only the empty title-bar
// surface drags.

import { isNativePane } from './desktop';

const isDesktopApp = typeof window !== 'undefined' && '__OTTO_DESKTOP__' in window;

const INTERACTIVE = 'button, a, input, textarea, select, label, [role="button"], [role="tab"], [contenteditable], [data-no-drag]';

export async function startWindowDrag(e: MouseEvent): Promise<void> {
  if (!isDesktopApp || isNativePane) return;
  if (e.button !== 0) return;
  // Don't hijack clicks meant for a control inside the drag surface.
  const target = e.target as HTMLElement | null;
  if (target?.closest(INTERACTIVE)) return;
  // The document handler also covers simple drag regions. Handle a gesture once.
  const gesture = e as MouseEvent & { ottoHandled?: boolean };
  if (gesture.ottoHandled) return;
  gesture.ottoHandled = true;
  try {
    const mod = await import('#desktop/window');
    const win = mod.getCurrentWindow();
    if (e.detail === 2) {
      await win.toggleMaximize();
      return;
    }
    await win.startDragging();
  } catch (err) {
    // eslint-disable-next-line no-console
    console.error('[window-drag] startDragging failed:', err);
  }
}

/** Svelte action attaching `startWindowDrag` on mousedown without requiring
 *  an interactive element role on chrome headers. */
export function windowDrag(node: HTMLElement, enabled = true) {
  let on = enabled;
  const handler = (e: MouseEvent) => {
    if (on) void startWindowDrag(e);
  };
  node.addEventListener('mousedown', handler);
  return {
    update(next: boolean) {
      on = next;
    },
    destroy() {
      node.removeEventListener('mousedown', handler);
    },
  };
}
