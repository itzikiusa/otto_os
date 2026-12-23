// Whether an element shows, for rows that hold something scarce only while they
// are looked at. One observer for the window: it takes clipping by the scroller
// a row sits in into account.
const updates = new WeakMap<Element, (on: boolean) => void>();
let observer: IntersectionObserver | null = null;

/** An attachment: `{@attach onScreen((on) => (visible = on))}`. */
export function onScreen(update: (on: boolean) => void): (node: HTMLElement) => () => void {
  return (node) => {
    if (typeof IntersectionObserver === 'undefined') {
      update(true);
      return () => {};
    }
    const seen = (observer ??= new IntersectionObserver((entries) => {
      for (const e of entries) updates.get(e.target)?.(e.isIntersecting);
    }));
    updates.set(node, update);
    seen.observe(node);
    return () => {
      seen.unobserve(node);
      updates.delete(node);
    };
  };
}
