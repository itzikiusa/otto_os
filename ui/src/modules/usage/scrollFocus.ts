import { createRafCoalescer } from '../../lib/rafCoalesce.ts';

// Make a scroll container keyboard-focusable (tabindex="0") only
// when its content actually overflows, so keyboard users can scroll wide tables
// with arrow keys without adding empty tab stops on wide viewports.
export function scrollFocus(node: HTMLElement): { destroy: () => void } {
  let lastOverflow: boolean | null = null;
  const update = () => {
    const overflows = node.scrollWidth > node.clientWidth + 1 || node.scrollHeight > node.clientHeight + 1;
    if (overflows === lastOverflow) return;
    lastOverflow = overflows;
    if (overflows) node.tabIndex = 0;
    else node.removeAttribute('tabindex');
  };
  update();
  if (typeof ResizeObserver === 'undefined') {
    return { destroy: () => {} };
  }
  const scheduleUpdate = createRafCoalescer(update);
  const observer = new ResizeObserver(scheduleUpdate);
  observer.observe(node);
  if (node.firstElementChild) observer.observe(node.firstElementChild);
  return { destroy: () => { scheduleUpdate.cancel(); observer.disconnect(); } };
}

// Only the usage body should scroll. scrollIntoView can also move the outer
// shell on compact screens, hiding the period controls until their next click.
export function focusSection(section: HTMLElement, target: HTMLElement | null = section): void {
  const body = section.closest('.page-body');
  if (body) body.scrollTop += section.getBoundingClientRect().top - body.getBoundingClientRect().top;
  target?.focus({ preventScroll: true });
}
