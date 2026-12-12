// Attach only to the element that owns scrolling. Leave ordinary pages and
// mouse-only sessions free of touch handlers and the indicator's styles.
export type RefreshList = () => Promise<unknown>;

export function pullToRefresh(node: HTMLElement, initial?: RefreshList) {
  if (!navigator.maxTouchPoints && !matchMedia('(any-pointer: coarse)').matches) return;
  let current: RefreshList | undefined;
  let stop: (() => void) | undefined;
  function update(next?: RefreshList) {
    if (next === current) return;
    current = next;
    stop?.();
    stop = undefined;
    if (next) void import('./pullGesture').then(({ listenForPull }) => {
      if (current === next && !stop) stop = listenForPull(node, next);
    }).catch(() => { /* Offline before first load: the ordinary refresh action still works. */ });
  }
  update(initial);
  return { update, destroy: () => update(undefined) };
}
