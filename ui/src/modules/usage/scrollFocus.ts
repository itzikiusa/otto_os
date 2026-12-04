// Focus-on-overflow Svelte action (shared by Diagnostics and Report tables):
// makes a horizontal scroll container keyboard-focusable (tabindex="0") only
// when its content actually overflows, so keyboard users can scroll wide tables
// with arrow keys without adding empty tab stops on wide viewports.
export function scrollFocus(node: HTMLElement): { destroy: () => void } {
  const update = () => {
    if (node.scrollWidth > node.clientWidth + 1) node.tabIndex = 0;
    else node.removeAttribute('tabindex');
  };
  update();
  if (typeof ResizeObserver === 'undefined') {
    return { destroy: () => {} };
  }
  const observer = new ResizeObserver(update);
  observer.observe(node);
  if (node.firstElementChild) observer.observe(node.firstElementChild);
  return { destroy: () => observer.disconnect() };
}
