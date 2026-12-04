// Aspect-fit (letterboxed) ImageBitmap draw onto a DPR-scaled canvas.

/** Backing-store size for a `box` at `dpr`, shrunk (aspect kept) so the
 *  contained picture is never drawn above the source's own pixels — a small
 *  frame on a big Retina pane would otherwise allocate a needlessly large store. */
export function backingSize(box: { width: number; height: number }, dpr: number, src: { width: number; height: number }): { width: number; height: number } {
  const w = box.width * dpr;
  const h = box.height * dpr;
  const fit = Math.min(w / src.width, h / src.height);
  const k = fit > 1 ? 1 / fit : 1;
  return { width: Math.max(1, Math.round(w * k)), height: Math.max(1, Math.round(h * k)) };
}

export function drawContainBitmap(
  canvas: HTMLCanvasElement | null,
  bitmap: ImageBitmap | null,
  box: { width: number; height: number },
): void {
  if (!canvas || !bitmap || box.width <= 0 || box.height <= 0) return;
  const { width: w, height: h } = backingSize(box, window.devicePixelRatio || 1, bitmap);
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
  }
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  ctx.clearRect(0, 0, w, h);
  const scale = Math.min(w / bitmap.width, h / bitmap.height);
  const dw = bitmap.width * scale;
  const dh = bitmap.height * scale;
  ctx.imageSmoothingQuality = 'high';
  ctx.drawImage(bitmap, (w - dw) / 2, (h - dh) / 2, dw, dh);
}
