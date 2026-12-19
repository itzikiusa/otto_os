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
  const saved = state[mode];
  const mount = new MutationObserver(findReader);
  let extent: ResizeObserver | undefined;
  let cancelRestore: (() => void) | undefined;

  function record(e: Event): void {
    const target = e.target;
    if (!cancelRestore && target instanceof HTMLElement && target.matches(selector) && target.clientHeight) {
      state[mode] = { left: target.scrollLeft, top: target.scrollTop };
    }
  }

  function findReader() {
    const el = host.querySelector<HTMLElement>(selector);
    if (!el) return;
    mount.disconnect();
    const content = !opts.preview && el.querySelector('.cm-content');
    if (content) {
      // WebKit may clamp even a wheel scroll to zero while CodeMirror
      // exchanges virtual gaps for lines. Keep the last measured document
      // height in the scroll area through that redraw. Measuring the content
      // independently lets the area shrink again after reflow or a refresh.
      extent = new ResizeObserver(([entry]) => {
        const height = entry?.borderBoxSize[0]?.blockSize;
        if (height) el.style.setProperty('--tf-source-height', `${height}px`);
      });
      extent.observe(content, { box: 'border-box' });
    }
    if (saved) cancelRestore = restoreWhenVisible(el, saved);
  }

  // The reader can mount behind the compact file tree, where scrolls into
  // its zero-height viewport are discarded. Wait for a visible layout.
  function restoreWhenVisible(el: HTMLElement, position: Position) {
    let frame = 0;
    const input = new AbortController();
    const layout = new ResizeObserver(() => {
      if (!el.clientHeight || !el.clientWidth || frame) return;
      // CodeMirror can replace its estimated line heights during the first
      // virtual redraw. Verify the offset once, never fighting user input.
      const apply = (verify: boolean) => {
        frame = 0;
        if (!el.clientHeight || !el.clientWidth) return;
        if (el.scrollTop !== position.top || el.scrollLeft !== position.left) el.scrollTo(position);
        if (verify) cancel();
        else frame = requestAnimationFrame(() => apply(true));
      };
      frame = requestAnimationFrame(() => apply(false));
    });
    function cancel() {
      layout.disconnect();
      cancelAnimationFrame(frame);
      input.abort();
      cancelRestore = undefined;
    }
    for (const type of ['pointerdown', 'wheel', 'touchstart', 'keydown']) {
      host.addEventListener(type, cancel, { capture: true, passive: true, signal: input.signal });
    }
    layout.observe(el);
    return cancel;
  }
  if (saved || !opts.preview) {
    mount.observe(host, { childList: true, subtree: true });
    findReader();
  }
  host.addEventListener('scroll', record, true);
  return {
    destroy() {
      mount.disconnect();
      extent?.disconnect();
      cancelRestore?.();
      host.removeEventListener('scroll', record, true);
    },
  };
}
