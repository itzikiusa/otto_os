import type { RefreshList } from './pullToRefresh';
import { toastError } from './toastError';
import { isTextEntry, onKeyboard } from './viewportFit';
import './pullGesture.css';

const RELEASE = 72;
const busy = new WeakSet<HTMLElement>();

// Entire rows can be buttons. Let them initiate a pull while leaving their
// discrete controls, text, drag handles and nested scrolling surfaces alone.
const interactive = [
  'input', 'textarea', 'select', 'a', 'canvas', 'video', 'iframe', '.btn', '.icon-btn',
  '[contenteditable]:not([contenteditable=false])', '[aria-haspopup]', '[data-no-pull]',
  '[role=checkbox]', '[role=radio]', '[role=switch]', '[role=tab]', '[role=spinbutton]',
  '[role=slider]', '[role=separator]', '[role=menu]', '[role=listbox]', '[role=dialog]',
  '.cm-editor', '.monaco-editor', '.xterm', '.terminal', '.maplibregl-map', '.leaflet-container',
  '.sheet', '.bottom-sheet', '[data-pull-refresh]',
].join(',');

function ownsTouch(node: HTMLElement, event: TouchEvent): boolean {
  for (const el of event.composedPath()) {
    if (el === node) return true;
    if (!(el instanceof Element)) continue;
    if (el.matches(interactive)) return false;
    if (el.scrollHeight > el.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(el).overflowY)) return false;
    if (el.scrollWidth > el.clientWidth + 1 && /auto|scroll/.test(getComputedStyle(el).overflowX)) return false;
  }
  return false;
}

function blocked(node: HTMLElement): boolean {
  const modal = document.querySelector('[aria-modal=true],dialog[open]');
  return !node.isConnected || node.scrollTop > 1 || node.closest('[inert],[hidden]') !== null
    || document.documentElement.dataset.kb === 'open'
    || (isTextEntry(document.activeElement) && (window.visualViewport?.height ?? innerHeight) < innerHeight - 1)
    || Math.abs((window.visualViewport?.scale ?? 1) - 1) > 0.01
    || document.getSelection()?.isCollapsed === false || !!document.querySelector('.ctx-menu')
    || (!!modal && !modal.contains(node));
}

export function listenForPull(node: HTMLElement, refresh: RefreshList) {
  let start: Touch | undefined;
  let badge: HTMLElement | undefined;
  let armed = false;
  node.dataset.pullRefresh = 'idle';

  function show(state: 'pull' | 'armed' | 'busy', label: string) {
    if (node.dataset.pullRefresh === state) return;
    node.dataset.pullRefresh = state;
    if (!badge) {
      const r = node.getBoundingClientRect();
      badge = document.createElement('div');
      badge.className = 'pull-refresh-status';
      badge.setAttribute('role', 'status');
      const left = Math.max(0, r.left);
      const right = Math.min(innerWidth, r.right);
      badge.style.left = Math.round((left + right) / 2) + 'px';
      badge.style.maxWidth = Math.max(0, right - left) + 'px';
      badge.style.top = Math.max(0, Math.min(r.top + 8, innerHeight - 44)) + 'px';
      document.body.append(badge);
    }
    badge.textContent = label;
  }
  function reset() {
    start = undefined;
    armed = false;
    document.removeEventListener('touchstart', cancel, true);
    badge?.remove();
    badge = undefined;
    node.dataset.pullRefresh = 'idle';
  }
  function cancel() {
    if (start) reset();
  }
  function begin(e: TouchEvent) {
    if (e.defaultPrevented || e.touches.length !== 1 || busy.has(node) || blocked(node) || !ownsTouch(node, e)) return;
    start = e.touches[0];
    // A second finger can land outside this pane.
    document.addEventListener('touchstart', cancel, { capture: true, passive: true });
  }
  function move(e: TouchEvent) {
    if (!start) return;
    const t = e.touches[0];
    if (e.defaultPrevented || e.touches.length !== 1 || t.identifier !== start.identifier || node.scrollTop > 1) return cancel();
    const dx = Math.abs(t.clientX - start.clientX);
    const dy = t.clientY - start.clientY;
    if (!badge && Math.max(dx, Math.abs(dy)) < 8) return;
    if (dy <= dx * 1.5 || (!badge && blocked(node))) return cancel();
    if (e.cancelable) e.preventDefault();
    armed = dy >= RELEASE;
    show(armed ? 'armed' : 'pull', armed ? 'Release to refresh' : 'Pull to refresh');
  }
  async function end(e: TouchEvent) {
    if (!start) return;
    const last = e.changedTouches[0];
    if (!armed || e.touches.length || !last || last.identifier !== start.identifier || blocked(node)) return cancel();
    const dy = last.clientY - start.clientY;
    if (dy < RELEASE || dy <= Math.abs(last.clientX - start.clientX) * 1.5) return cancel();
    if (e.cancelable) e.preventDefault();
    start = undefined;
    document.removeEventListener('touchstart', cancel, true);
    busy.add(node);
    show('busy', 'Refreshing…');
    try {
      await refresh();
    } catch (error) {
      if (badge) toastError('Couldn’t refresh', error);
    } finally {
      busy.delete(node);
      if (badge) reset();
    }
  }
  const stop = onKeyboard(({ open }) => { if (open) cancel(); });
  node.addEventListener('touchstart', begin, { passive: true });
  node.addEventListener('touchmove', move, { passive: false });
  node.addEventListener('touchend', end);
  node.addEventListener('touchcancel', cancel);
  window.addEventListener('pagehide', cancel);
  window.addEventListener('resize', cancel);
  return () => {
    reset();
    delete node.dataset.pullRefresh;
    stop();
    node.removeEventListener('touchstart', begin);
    node.removeEventListener('touchmove', move);
    node.removeEventListener('touchend', end);
    node.removeEventListener('touchcancel', cancel);
    window.removeEventListener('pagehide', cancel);
    window.removeEventListener('resize', cancel);
  };
}
