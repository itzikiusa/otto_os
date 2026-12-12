// Keyboard ownership for custom modal surfaces (drawers and the palette).
// Inner controls handle their own keys first; only the top dialog traps Tab.
// Safari does not focus pointer-clicked buttons. Remember the activating
// control until focus or another user interaction moves on. File choosers and
// async reads can open a sheet well after the click's initial render flush.
// On a touch screen the system Back closes it like Escape (backCloses.ts).
import { backCloses } from './backCloses';
let activatingControl: HTMLElement | null = null;
if (typeof document !== 'undefined') {
  document.addEventListener('pointerdown', () => { activatingControl = null; }, true);
  document.addEventListener('keydown', () => { activatingControl = null; }, true);
  document.addEventListener('focusin', () => { activatingControl = null; }, true);
  document.addEventListener('click', (event) => {
    const control = event.target instanceof Element
      ? event.target.closest<HTMLElement>('button, a[href], input, select, textarea, [tabindex]')
      : null;
    // Defer visibility/disabled checks to dialogReturnTarget() to avoid forced
    // layout reflow on every click. Keep an earlier trusted trigger if it
    // programmatically triggers a hidden input click (isTrusted === false).
    if (control && (event.isTrusted || !activatingControl)) {
      activatingControl = control;
    }
  }, true);
}

function isUsableControl(el: HTMLElement): boolean {
  return el.isConnected && !el.closest('[inert]') && !el.matches(':disabled') && el.getClientRects().length > 0;
}

/** Responsive remounts can request autofocus behind an active sheet or
 *  beside a reader. Only the surface holding focus may move it then. */
export function canAutoFocus(target: HTMLElement | null): boolean {
  const owner = document.activeElement?.closest('[aria-modal="true"], [data-preserve-focus]');
  return !owner || owner.contains(target) || !owner.getClientRects().length;
}

export function dialogReturnTarget(): HTMLElement | null {
  const candidate = activatingControl;
  activatingControl = null;
  if (candidate && isUsableControl(candidate)) return candidate;
  return document.activeElement instanceof HTMLElement ? document.activeElement : null;
}

/** Capture a return scope as well as the trigger: asynchronous updates may
 * remove or disable that trigger while a child sheet is open. Both callers
 * already defer and check focus ownership. Deferring again can steal focus
 * from the action's explicit destination, e.g. Insert @file into composer. */
export function dialogFocusReturn(): () => void {
  const previous = dialogReturnTarget();
  const scope = previous?.closest<HTMLElement>('[role="dialog"][aria-modal="true"]');
  const navId = previous?.dataset.navId;
  return () => {
    if (previous && isUsableControl(previous)) {
      previous.focus({ preventScroll: true });
      if (document.activeElement === previous) return;
    }
    // Crossing a breakpoint can replace the navigator with a rail and back.
    if (navId && !scope) {
      const current = Array.from(document.querySelectorAll<HTMLElement>(`[data-nav-id="${CSS.escape(navId)}"]`)).find(isUsableControl);
      if (current) {
        current.focus({ preventScroll: true });
        if (document.activeElement === current) return;
      }
    }
    const container = scope?.isConnected ? scope : document.querySelector<HTMLElement>('main');
    const fallback = Array.from(container?.querySelectorAll<HTMLElement>(
      'a[href], button, input, select, textarea, [tabindex]',
    ) ?? []).find((el) => el.tabIndex >= 0 && isUsableControl(el));
    fallback?.focus({ preventScroll: true });
  };
}

export function dialogFocus(node: HTMLElement, onEscape: () => void) {
  const restoreFocus = dialogFocusReturn();
  const controls = () => Array.from(node.querySelectorAll<HTMLElement>(
    'a[href], button, input, select, textarea, [tabindex]',
  )).filter((el) => el.tabIndex >= 0 && !el.matches(':disabled') && !el.closest('[inert]') && el.getClientRects().length > 0);
  const topmost = () => {
    const dialogs = Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"][aria-modal="true"]'))
      .filter((el) => el.getClientRects().length > 0);
    return dialogs.at(-1) === node;
  };
  const frame = requestAnimationFrame(() => {
    if (topmost() && !node.contains(document.activeElement)) controls()[0]?.focus({ preventScroll: true });
  });
  function onKey(event: KeyboardEvent): void {
    if (event.key !== 'Escape' && event.key !== 'Tab') return;
    if (event.defaultPrevented || event.isComposing || !topmost()) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopImmediatePropagation();
      onEscape();
    } else if (event.key === 'Tab') {
      const items = controls();
      const index = items.indexOf(document.activeElement as HTMLElement);
      if (!items.length || index < 0 || (event.shiftKey ? index === 0 : index === items.length - 1)) {
        event.preventDefault();
        (event.shiftKey ? items.at(-1) : items[0])?.focus({ preventScroll: true });
      }
    }
  }
  window.addEventListener('keydown', onKey);
  const releaseBack = backCloses(onEscape);
  return {
    destroy() {
      releaseBack();
      cancelAnimationFrame(frame);
      window.removeEventListener('keydown', onKey);
      queueMicrotask(() => {
        if (document.activeElement === document.body || node.contains(document.activeElement)) restoreFocus();
      });
    },
  };
}
