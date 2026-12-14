// A list and its detail can resize each other. Read once on mount so hidden
// rows release navigation immediately. During observer delivery use only the
// reported width, then let any resulting layout changes wait for a new frame.
export function observeRowWidth(row: HTMLElement, setWidth: (width: number) => void) {
  let width = row.clientWidth;
  let pending = width;
  let frame: number | undefined;
  setWidth(width);

  function applyWidth() {
    if (pending === width) return;
    width = pending;
    setWidth(width);
  }

  const observer = new ResizeObserver(([entry]) => {
    if (!entry) return;
    pending = entry.contentRect.width;
    if (frame !== undefined || pending === width) return;
    frame = requestAnimationFrame(() => {
      frame = undefined;
      applyWidth();
    });
  });
  observer.observe(row);
  return {
    // An immediate measurement after a shell change supersedes a queued one.
    measure() {
      pending = row.clientWidth;
      applyWidth();
    },
    destroy() {
      observer.disconnect();
      if (frame !== undefined) cancelAnimationFrame(frame);
    },
  };
}
