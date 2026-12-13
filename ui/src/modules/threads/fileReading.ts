// Keep positions only for living tabs. Reopening a path from a line link
// creates a new tab object and intentionally reveals the requested line.
import type { OpenFileTab } from './threadsStoreTypes';

/** Most files need only a basename. Expand matching names until the
 * shortest visible suffix identifies each tab, including to screen readers. */
export function fileTabLabels(tabs: readonly Pick<OpenFileTab, 'path'>[]): string[] {
  const parts = tabs.map(({ path }) => path.split('/'));
  const groups = new Map<string, number>();
  for (const path of parts) {
    for (let i = path.length - 1; i >= 0; i--) {
      const suffix = path.slice(i).join('/');
      groups.set(suffix, (groups.get(suffix) ?? 0) + 1);
    }
  }
  return parts.map((path) => {
    for (let i = path.length - 1; i >= 0; i--) {
      const suffix = path.slice(i).join('/');
      if (groups.get(suffix) === 1) return suffix;
    }
    return path.join('/');
  });
}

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
