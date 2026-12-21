// Keyboard ownership for custom modal surfaces (drawers and the palette).
// Inner controls handle their own keys first; only the top dialog traps Tab.
// Safari does not focus pointer-clicked buttons. Remember the activating
// control until focus or another user interaction moves on. File choosers and
// async reads can open a sheet well after the click's initial render flush.
// On a touch screen the system Back closes it like Escape (backCloses.ts).
import { backCloses } from './backCloses';
const controls = 'button, a[href], input, select, textarea, [tabindex]';
const modal = '[role="dialog"][aria-modal="true"]';
let activatingControl: HTMLElement | null = null;
if (typeof document !== 'undefined') {
  for (const type of ['pointerdown', 'keydown', 'focusin']) {
    document.addEventListener(type, () => { activatingControl = null; }, true);
  }
  document.addEventListener('click', (event) => {
    const control = event.target instanceof Element
      ? event.target.closest<HTMLElement>(controls)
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
  return el !== document.body && el.isConnected && !el.closest('[inert]') && !el.matches(':disabled') && el.getClientRects().length > 0;
}

/** Responsive remounts can request autofocus behind an active sheet or
 *  beside a reader. Only the surface holding focus may move it then. */
export function canAutoFocus(target: HTMLElement | null): boolean {
  const owner = document.activeElement?.closest('[aria-modal="true"], [data-preserve-focus]');
  return !owner || owner.contains(target) || !owner.getClientRects().length;
}

const edgeButton = '[data-testid="open-side-panel"], [data-testid="statusbar-side-panel"]';
export function dialogReturnTarget(): HTMLElement | null {
  const candidate = activatingControl;
  activatingControl = null;
  if (candidate && (isUsableControl(candidate) || candidate.matches(edgeButton))) return candidate;
  return document.activeElement instanceof HTMLElement ? document.activeElement : null;
}

/** Capture a return scope as well as the trigger: asynchronous updates may
 * remove or disable that trigger while a child sheet is open. Both callers
 * already defer and check focus ownership. Deferring again can steal focus
 * from the action's explicit destination, e.g. Insert @file into composer. */
export function dialogFocusReturn(previous = dialogReturnTarget()): () => void {
  const path = () => globalThis.location?.hash.split('?')[0];
  const origin = path();
  const scope = previous?.closest<HTMLElement>(modal);
  const navId = previous?.dataset.navId;
  const workspace = '[data-testid="nav-ws-switcher"]';
  const replacement = previous?.matches(edgeButton) ? edgeButton :
    !scope && previous?.matches(workspace) ? workspace :
    navId && !scope ? `[data-nav-id="${CSS.escape(navId)}"]` : null;
  return () => {
    // The action can navigate just after closing the menu. Let an editor's
    // own autofocus win, otherwise offer the destination heading.
    requestAnimationFrame(() => {
      if (path() !== origin && (document.activeElement === document.body || document.activeElement === previous)) focusDestination(previous);
    });
    if (path() !== origin) return;
    if (previous && isUsableControl(previous)) {
      previous.focus({ preventScroll: true });
      if (document.activeElement === previous) return;
    }
    // Crossing a breakpoint can replace the navigator with a rail and back.
    if (replacement) {
      const current = Array.from(document.querySelectorAll<HTMLElement>(replacement)).find(isUsableControl);
      if (current) {
        current.focus({ preventScroll: true });
        if (document.activeElement === current) return;
      }
    }
    const container = scope?.isConnected ? scope : document.querySelector<HTMLElement>('[data-shell-center], main');
    const fallback = Array.from(container?.querySelectorAll<HTMLElement>(controls) ?? []).find(tabbable);
    fallback?.focus({ preventScroll: true });
  };
}

function tabbable(el: HTMLElement): boolean {
  return el.tabIndex >= 0 && isUsableControl(el);
}

export function dialogControls(node: HTMLElement): HTMLElement[] {
  return Array.from(node.querySelectorAll<HTMLElement>(controls)).filter(tabbable);
}

/** WebKit can skip every button on plain Tab and send focus to the browser.
 * Step explicitly for a button-only dialog. In a form let native Tab order
 * handle controls such as radio groups and editors, wrapping at the edges. */
export function trapDialogTab(event: KeyboardEvent, items: HTMLElement[]) {
  if (event.defaultPrevented || event.isComposing || event.metaKey || event.ctrlKey) return;
  const i = items.indexOf(document.activeElement as HTMLElement);
  const next = i + (event.shiftKey ? -1 : 1);
  const wrap = i < 0 || next < 0 || next >= items.length;
  if (!wrap && !items.every(el => el instanceof HTMLButtonElement && el.tabIndex === 0)) return;
  event.preventDefault();
  const target = wrap ? (event.shiftKey ? items.at(-1) : items[0]) : items[next];
  target?.focus();
}

function focusDestination(previous: HTMLElement | null): void {
  const root = document.querySelector<HTMLElement>('[data-shell-center]');
  if (!root) return;
  // The hash changes before the router has loaded the destination. Focusing
  // the outgoing heading here loses focus when its page becomes inert.
  const destination = () => location.hash.replace(/^#\/?/, '').split(/[/?]/)[0] || 'agents';
  const requested = destination();
  const place = () => {
    if (root.dataset.shellModule && root.dataset.shellModule !== requested) return false;
    const target = Array.from(root.querySelectorAll<HTMLElement>('h1, [contenteditable="true"], [data-autofocus]')).find(isUsableControl);
    if (!target) return false;
    if (!target.hasAttribute('tabindex')) target.tabIndex = -1;
    target.focus({ preventScroll: true });
    return true;
  };
  if (place()) return;
  // A lazily loaded page may still be showing its skeleton.
  const observer = new MutationObserver(() => {
    const moved = document.activeElement !== document.body && document.activeElement !== previous;
    if (moved || destination() !== requested || place()) observer.disconnect();
  });
  observer.observe(root, { subtree: true, childList: true, attributeFilter: ['data-shell-module', 'inert'] });
  setTimeout(() => observer.disconnect(), 2000);
}

// Commands run while the palette is still mounted. Preserve its opener
// instead of capturing a search field that disappears on the next flush.
const dialogLaunchers = new WeakMap<HTMLElement, () => void>();
export function launcherFocusReturn(): () => void {
  const previous = dialogReturnTarget();
  const dialog = previous?.closest<HTMLElement>(modal);
  return (dialog && dialogLaunchers.get(dialog)) || dialogFocusReturn(previous);
}

export function dialogFocus(node: HTMLElement, onEscape: () => void) {
  const restoreFocus = dialogFocusReturn();
  dialogLaunchers.set(node, restoreFocus);
  const topmost = () => {
    const dialogs = Array.from(document.querySelectorAll<HTMLElement>(modal))
      .filter((el) => el.getClientRects().length > 0);
    return dialogs.at(-1) === node;
  };
  const frame = requestAnimationFrame(() => {
    if (topmost() && !node.contains(document.activeElement)) dialogControls(node)[0]?.focus({ preventScroll: true });
  });
  function onKey(event: KeyboardEvent): void {
    if (event.key !== 'Escape' && event.key !== 'Tab') return;
    if (event.defaultPrevented || event.isComposing || !topmost()) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopImmediatePropagation();
      onEscape();
    } else if (event.key === 'Tab') {
      trapDialogTab(event, dialogControls(node));
    }
  }
  window.addEventListener('keydown', onKey);
  const releaseBack = backCloses(onEscape);
  return {
    destroy() {
      dialogLaunchers.delete(node);
      releaseBack();
      cancelAnimationFrame(frame);
      window.removeEventListener('keydown', onKey);
      queueMicrotask(() => {
        if (document.activeElement === document.body || node.contains(document.activeElement)) restoreFocus();
      });
    },
  };
}
