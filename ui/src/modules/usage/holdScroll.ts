/** Rows that arrive or change height above the reader must not move what they
 *  are reading: the page body scrolls by the same amount. (Not every webview
 *  anchors scrolling by itself, so this replaces that anchoring here.) */
export function holdScroll(node: HTMLElement): { destroy: () => void } {
  const body = node.closest<HTMLElement>('.page-body');
  if (!body || typeof ResizeObserver === 'undefined') return { destroy: () => {} };
  const anchoring = body.style.overflowAnchor;
  body.style.overflowAnchor = 'none';
  let height = node.offsetHeight;
  let below = false;
  const engage = (event: Event) => { below = !node.contains(event.target as Node); };
  body.addEventListener('pointerdown', engage, true);
  body.addEventListener('focusin', engage);
  const observer = new ResizeObserver(() => {
    const delta = node.offsetHeight - height;
    height += delta;
    // At the top of an untouched page the section itself is being read.
    if (delta && (body.scrollTop > 0 || below)) body.scrollTop += delta;
  });
  observer.observe(node);
  return {
    destroy: () => {
      observer.disconnect();
      body.removeEventListener('pointerdown', engage, true);
      body.removeEventListener('focusin', engage);
      body.style.overflowAnchor = anchoring;
    },
  };
}
