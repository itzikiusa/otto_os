// Only the full shell owns navigation listeners. Popover, login and tray
// documents can use the route loader without paying for these listeners.
import { auth } from '../lib/stores/auth.svelte';
import { loadPage, warmKey } from './pages.svelte';

/** The route id a sidebar/bottom-nav control navigates to (`data-nav-id`). */
function navIdAt(target: EventTarget | null): string | null {
  const el = (target as Element | null)?.closest?.('[data-nav-id]');
  return el ? (el as HTMLElement).dataset.navId ?? null : null;
}

/** Hover-intent delay before prefetching a hovered nav item, avoiding wasted
 *  chunk downloads/parses when sweeping the pointer across the sidebar while
 *  warming chunks before a click lands. */
export const NAV_HOVER_INTENT_MS = 20;

/** Hover-intent (20 ms), immediate `pointerdown`, and keyboard `focusin` on any
 *  `[data-nav-id]` control warm that page's chunk idempotently per module ID. */
export function installNavPrefetch(): () => void {
  let hoverTimer: ReturnType<typeof setTimeout> | null = null;
  let hoveredId: string | null = null;

  const clearHover = (): void => {
    if (hoverTimer !== null) {
      clearTimeout(hoverTimer);
      hoverTimer = null;
    }
    hoveredId = null;
  };

  const warmNow = (id: string): void => {
    const key = warmKey(id.split('/'));
    if (key) void loadPage(key).catch(() => {});
  };

  const onPointerOver = (e: Event): void => {
    const id = navIdAt(e.target);
    if (!id) {
      clearHover();
      return;
    }
    if (id === hoveredId) return;
    clearHover();
    if (!warmKey(id.split('/'))) return;
    const owner = auth.me;
    hoveredId = id;
    hoverTimer = setTimeout(() => {
      hoverTimer = null;
      hoveredId = null;
      if (owner === auth.me) warmNow(id);
    }, NAV_HOVER_INTENT_MS);
  };

  const onPointerOut = (e: Event): void => {
    if (!hoveredId) return;
    const related = (e as PointerEvent).relatedTarget ?? null;
    if (navIdAt(related) !== hoveredId) clearHover();
  };

  const onImmediate = (e: Event): void => {
    clearHover();
    const id = navIdAt(e.target);
    if (id) warmNow(id);
  };

  document.addEventListener('pointerover', onPointerOver, { passive: true });
  document.addEventListener('pointerout', onPointerOut, { passive: true });
  document.addEventListener('pointerdown', onImmediate, { passive: true });
  document.addEventListener('focusin', onImmediate);
  return () => {
    clearHover();
    document.removeEventListener('pointerover', onPointerOver);
    document.removeEventListener('pointerout', onPointerOut);
    document.removeEventListener('pointerdown', onImmediate);
    document.removeEventListener('focusin', onImmediate);
  };
}
