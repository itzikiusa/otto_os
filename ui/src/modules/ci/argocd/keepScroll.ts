// Keep a scroller's position (DESIGN §6 "kept state"): restore `top` once the
// content is `ready`, then report every scroll. `inner` names a descendant
// that scrolls (a VirtualList's .vlist); scroll does not bubble, so it is
// listened for in the capture phase on the wrapper.
export interface KeepScroll {
  top: number;
  ready: boolean;
  onscroll: (top: number) => void;
  inner?: string;
}

export function keepScroll(node: HTMLElement, params: KeepScroll): { update: (p: KeepScroll) => void; destroy: () => void } {
  let p = params;
  let restored = false;
  const el = (): HTMLElement => (p.inner ? node.querySelector<HTMLElement>(p.inner) : null) ?? node;
  const restore = (): void => {
    if (restored || !p.ready) return;
    restored = true;
    if (p.top > 0) requestAnimationFrame(() => (el().scrollTop = p.top));
  };
  const onScroll = (e: Event): void => {
    if (restored && e.target === el()) p.onscroll(el().scrollTop);
  };
  node.addEventListener('scroll', onScroll, true);
  restore();
  return {
    update(next) {
      p = next;
      restore();
    },
    destroy: () => node.removeEventListener('scroll', onScroll, true),
  };
}
