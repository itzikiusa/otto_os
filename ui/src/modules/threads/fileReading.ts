// Keep positions only for living tabs. Reopening a path from a line link
// creates a new tab object and intentionally reveals the requested line.
import type { OpenFileTab } from './threadsStoreTypes';

type Position = { left: number; top: number };
const positions = new WeakMap<OpenFileTab, { source?: Position; preview?: Position }>();

export function fileReading(host: HTMLElement, opts: { tab: OpenFileTab; preview: boolean }) {
  const mode = opts.preview ? 'preview' : 'source';
  const state = positions.get(opts.tab) ?? {};
  positions.set(opts.tab, state);
  const selector = opts.preview ? '[data-preview-scroll]' : '.cm-scroller';
  let frame = 0;

  function record(e: Event): void {
    const target = e.target;
    if (target instanceof HTMLElement && target.matches(selector) && target.clientHeight) {
      state[mode] = { left: target.scrollLeft, top: target.scrollTop };
    }
  }

  // Either reader may mount asynchronously. Observe only until it appears.
  const saved = state[mode];
  const observer = new MutationObserver(restore);
  function restore(): void {
    const el = host.querySelector<HTMLElement>(selector);
    if (!el || !saved) return;
    observer.disconnect();
    frame = requestAnimationFrame(() => el.scrollTo(saved));
  }
  if (saved) {
    observer.observe(host, { childList: true, subtree: true });
    restore();
  }
  host.addEventListener('scroll', record, true);
  return {
    destroy() {
      observer.disconnect();
      cancelAnimationFrame(frame);
      host.removeEventListener('scroll', record, true);
    },
  };
}
