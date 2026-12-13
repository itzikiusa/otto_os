// G-568: geometry checks instead of eyeballing narrow widths. One call asserts
// that the visible controls of a surface are laid out soundly: no two overlap,
// each lies inside the viewport or inside a scroll container, each is large
// enough to hit, and every open dialog has a close control.
import type { Page } from '@playwright/test';

export interface ControlBox {
  /** What the failure message names (tag, test id, label). */
  key: string;
  x: number;
  y: number;
  w: number;
  h: number;
  /** Inside an ancestor that scrolls (overflow auto/scroll): may lie past the viewport. */
  scrolls: boolean;
  /** The control's own size when clipping left less of it visible (x/y/w/h). */
  own?: { w: number; h: number };
}

/** Pure: what is wrong with these boxes in a `vw` × `vh` viewport. Edges
 *  that merely touch (≤ 1 px) are not an overlap; sub-pixel rounding is not a bug. */
export function layoutProblems(boxes: ControlBox[], vw: number, vh: number, minSize = 24): string[] {
  const out: string[] = [];
  for (const b of boxes) {
    const { w, h } = b.own ?? b;
    if (w < minSize - 0.5 || h < minSize - 0.5) out.push(`${b.key} is ${Math.round(w)}×${Math.round(h)} px (min ${minSize})`);
    const inside = b.x >= -1 && b.y >= -1 && b.x + b.w <= vw + 1 && b.y + b.h <= vh + 1;
    if (!inside && !b.scrolls) out.push(`${b.key} lies outside the viewport and no container scrolls to it`);
  }
  for (let i = 0; i < boxes.length; i++) {
    for (let j = i + 1; j < boxes.length; j++) {
      const a = boxes[i];
      const b = boxes[j];
      const dx = Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x);
      const dy = Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y);
      if (dx > 1 && dy > 1) out.push(`${a.key} overlaps ${b.key} by ${Math.round(dx)}×${Math.round(dy)} px`);
    }
  }
  return out;
}

/** The outermost visible buttons, inputs, selects and tabs inside `root`,
 *  and the open dialogs that lack a close control. */
async function measure(page: Page, root: string): Promise<{ boxes: ControlBox[]; noClose: string[]; vw: number; vh: number }> {
  return page.evaluate((root) => {
    const sel = 'button, input:not([type=hidden]), select, textarea, [role=tab]';
    const scope = document.querySelector(root) ?? document.body;
    const all = [...scope.querySelectorAll<HTMLElement>(sel)].filter((el) => {
      const r = el.getBoundingClientRect();
      const s = getComputedStyle(el);
      return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && el.closest('[inert], [aria-hidden=true]') === null;
    });
    // A control nested in another (an input inside a pill button) is one
    // target; a checkbox inside a <label> is hit through the whole label.
    const target = (el: HTMLElement): HTMLElement => (el.matches('input') && el.closest('label')) || el;
    const outer = all.filter((el) => !all.some((o) => o !== el && o.contains(el)));
    const boxes: ControlBox[] = [];
    for (const el of outer) {
      // The part left visible by clipping ancestors: a tab scrolled out of a
      // strip is reachable by scrolling, not overlapping its neighbours.
      const r = target(el).getBoundingClientRect();
      let [x0, y0, x1, y1] = [r.left, r.top, r.right, r.bottom];
      let scrolls = false;
      for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) {
        const s = getComputedStyle(p);
        if (s.overflowX === 'visible' && s.overflowY === 'visible') continue;
        if (/(auto|scroll)/.test(s.overflowX + s.overflowY)) scrolls = true;
        const c = p.getBoundingClientRect();
        [x0, y0, x1, y1] = [Math.max(x0, c.left), Math.max(y0, c.top), Math.min(x1, c.right), Math.min(y1, c.bottom)];
      }
      const name = el.getAttribute('data-testid') ?? el.getAttribute('aria-label') ?? el.textContent?.trim().slice(0, 30) ?? '';
      const key = `${el.tagName.toLowerCase()} "${name}"`;
      if (x1 - x0 <= 1 || y1 - y0 <= 1) {
        if (!scrolls) boxes.push({ key: `${key} (clipped out of sight)`, x: -1e4, y: -1e4, w: r.width, h: r.height, scrolls: false });
        continue;
      }
      // Size is the control's own; position and overlap use the visible part.
      boxes.push({ key, x: x0, y: y0, w: x1 - x0, h: y1 - y0, scrolls, own: { w: r.width, h: r.height } });
    }
    const noClose = [...document.querySelectorAll<HTMLElement>('[role=dialog], [role=alertdialog], dialog[open]')]
      .filter((d) => d.getBoundingClientRect().width > 0)
      .filter((d) => ![...d.querySelectorAll('button')].some((b) => /close|cancel|dismiss|done/i.test(`${b.getAttribute('aria-label') ?? ''} ${b.textContent ?? ''}`)))
      .map((d) => d.getAttribute('aria-label') ?? d.className);
    return { boxes, noClose, vw: innerWidth, vh: innerHeight };
  }, root);
}

/** Every problem found in `root` (pass `minSize: 44` for touch layouts). */
export async function layoutReport(page: Page, root = '.center', opts: { minSize?: number } = {}): Promise<string[]> {
  const { boxes, noClose, vw, vh } = await measure(page, root);
  return [...layoutProblems(boxes, vw, vh, opts.minSize), ...noClose.map((d) => `dialog "${d}" has no close control`)];
}

/** Throws with every problem found in `root`. */
export async function expectLayoutSound(page: Page, root = '.center', opts: { minSize?: number } = {}): Promise<void> {
  const problems = await layoutReport(page, root, opts);
  if (problems.length) throw new Error(`layout not sound at ${page.viewportSize()?.width} px:\n  ${problems.join('\n  ')}`);
}

/** Check actual browser hit testing as well as layout rectangles. Pass a
 *  specific set of visible actions so an absent control cannot pass silently.
 *  Record every receiving element, including transparent interceptors. */
export async function pointerDestinations(actions: import('@playwright/test').Locator, revealTabs = false) {
  return actions.evaluateAll((nodes, revealTabs) => {
    function label(node: Element | null) {
      if (!node) return '(outside viewport)';
      const name = node.getAttribute('data-testid') || node.getAttribute('aria-label')
        || node.id || node.textContent?.trim().slice(0, 48) || node.getAttribute('class') || '';
      return node.tagName.toLowerCase() + ' ' + name;
    }
    return nodes.flatMap(target => {
      // A long horizontal tab strip exposes More tabs while later choices
      // are scrolled out. Bring each tab into its own scroller for the probe,
      // then put it back. Never move the page or dismiss an overlay.
      let r = target.getBoundingClientRect();
      let restore: (() => void) | undefined;
      if (revealTabs && target.matches('[role=tab]')) {
        for (let p = target.parentElement; p; p = p.parentElement) {
          if (!/auto|scroll/.test(getComputedStyle(p).overflowX) || p.scrollWidth <= p.clientWidth) continue;
          const strip = p;
          const frame = strip.getBoundingClientRect();
          if (r.left < frame.left || r.right > frame.right) {
            const left = strip.scrollLeft;
            strip.scrollTo({ left: left + r.left - frame.left - (frame.width - r.width) / 2, behavior: 'instant' });
            restore = () => strip.scrollTo({ left, behavior: 'instant' });
            r = target.getBoundingClientRect();
          }
          break;
        }
      }
      const inset = Math.min(r.width, r.height) * 0.23;
      const points = [
        ['center', r.left + r.width / 2, r.top + r.height / 2],
        ['top left', r.left + inset, r.top + inset],
        ['top right', r.right - inset, r.top + inset],
        ['bottom left', r.left + inset, r.bottom - inset],
        ['bottom right', r.right - inset, r.bottom - inset],
      ] as const;
      const probes = points.map(([point, x, y]) => {
        const hit = document.elementFromPoint(x, y);
        const vv = window.visualViewport;
        const visible = !vv || (x >= vv.offsetLeft && y >= vv.offsetTop && x < vv.offsetLeft + vv.width && y < vv.offsetTop + vv.height);
        const ok = visible && !!hit && (target.contains(hit) || (hit.closest('label')?.control === target));
        return { target: label(target), point, x: Math.round(x), y: Math.round(y), received: label(hit), visible, revealed: !!restore, ok };
      });
      restore?.();
      return probes;
    });
  }, revealTabs);
}
