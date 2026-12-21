// Record focus and scroll synchronously, before a hidden route replaces the page.
import type { LightOriginScreen } from '../lib/phone/lightModeFlow';

export type Screen = LightOriginScreen & { scroller?: string };
export let origin: Screen | null = null;

export function currentRoute(): string {
  // The router decodes each segment. Read the committed hash to keep escaped
  // slashes and ampersands in file names intact across a round trip.
  return location.hash.replace(/^#\/?/, '');
}

export function clearLightOrigin(): void { origin = null; }

/** Track the active page before a route change removes it. A retained but
 *  inert PageSlot and the navigation drawer are never the reading surface. */
export function rememberLightOrigin(route: string, workspaceId: string | null): () => void {
  const root = document.getElementById('app-content');
  const screen: Screen = { route, workspaceId, scrollTop: 0, anchorId: null };
  origin = screen;
  if (!root) return () => {};
  function capture(event?: Event) {
    const el = event?.target;
    if (!(el instanceof HTMLElement) || el.closest('[inert]')) return;
    if (event?.type === 'scroll') {
      screen.scrollTop = el.scrollTop;
      screen.scroller = el.id ? '#' + CSS.escape(el.id) : el.dataset.testid
        ? '[data-testid="' + CSS.escape(el.dataset.testid) + '"]'
        : el.classList.length ? '.' + CSS.escape(el.classList[0]) : undefined;
    } else if (el.id) screen.anchorId = el.id;
  }
  const body = [...root.querySelectorAll<HTMLElement>('.page-body')].find(el => !el.closest('[inert]'));
  screen.scrollTop = body?.scrollTop ?? 0;
  root.addEventListener('scroll', capture, true);
  root.addEventListener('focusin', capture);
  root.addEventListener('pointerdown', capture);
  return () => {
    root.removeEventListener('scroll', capture, true);
    root.removeEventListener('focusin', capture);
    root.removeEventListener('pointerdown', capture);
  };
}
