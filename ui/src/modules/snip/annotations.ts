// Annotation object model + canvas renderer for the snip editor.
//
// Pure TS (no Svelte imports) so the geometry/rendering layer is testable and
// the component stays presentational. All coordinates live in IMAGE-PIXEL
// space — the component maps pointer events through its CSS scale factor, and
// `flatten()` re-renders at the image's natural resolution, so exports stay
// crisp on retina captures regardless of on-screen zoom.

export type Tool =
  | 'select'
  | 'rect'
  | 'ellipse'
  | 'arrow'
  | 'line'
  | 'pen'
  | 'highlight'
  | 'text'
  | 'pixelate'
  | 'badge';

export interface Pt {
  x: number;
  y: number;
}

export interface Anno {
  id: number;
  tool: Exclude<Tool, 'select'>;
  /** Bounding pair — for pen/highlight it tracks the path's bbox. */
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  /** Freehand path (pen/highlight). */
  points?: Pt[];
  /** Text content (text tool). */
  text?: string;
  /** Optional wrap width in image px matching the editor textarea. */
  maxW?: number;
  color: string;
  /** Stroke width in image px. */
  stroke: number;
  /** Font size in image px (text). */
  font: number;
  /** Badge ordinal (badge tool). */
  n?: number;
}

export const PALETTE = [
  '#e5484d', // red (default)
  '#f76b15', // orange
  '#ffe629', // yellow
  '#46a758', // green
  '#0090ff', // blue
  '#8e4ec6', // purple
  '#1c2024', // near-black
  '#ffffff', // white
] as const;

/** Stroke widths (S/M/L) in image px; scaled up-front for retina images. */
export const STROKES = [3, 5, 9] as const;
/** Font sizes (S/M/L) in image px. */
export const FONTS = [16, 24, 36] as const;

const HANDLE_HIT = 10;

function norm(a: Anno): { x: number; y: number; w: number; h: number } {
  const x = Math.min(a.x1, a.x2);
  const y = Math.min(a.y1, a.y2);
  return { x, y, w: Math.abs(a.x2 - a.x1), h: Math.abs(a.y2 - a.y1) };
}

/** Text is measured at render time; keep the last box so hit-testing works. */
const textBoxes = new Map<number, { x: number; y: number; w: number; h: number }>();

export function badgeRadius(a: Anno): number {
  return Math.max(12, a.font * 0.75);
}

// ── Rendering ────────────────────────────────────────────────────────────────

export interface DisplayMetrics {
  scale: number;
  cw: number;
  ch: number;
  cssW: number;
  cssH: number;
}

/** Compute interactive backing-store size scaled to the display box (up to 2x
 *  DPR, never above natural resolution) so 5K snips use ~4-18x less RAM and
 *  blit cost during editing while `flatten()` stays full resolution (M24). */
export function displayMetricsFor(
  imgW: number,
  imgH: number,
  viewW: number,
  viewH: number,
  dpr = 1,
): DisplayMetrics {
  const fit = Math.min(1, Math.max(1, viewW) / imgW, Math.max(1, viewH) / imgH);
  const scale = Math.min(1, Math.max(0.05, fit * Math.min(dpr || 1, 2)));
  return {
    scale,
    cw: Math.max(1, Math.round(imgW * scale)),
    ch: Math.max(1, Math.round(imgH * scale)),
    cssW: Math.max(1, Math.round(imgW * fit)),
    cssH: Math.max(1, Math.round(imgH * fit)),
  };
}

/** Draw the base image + all annotations onto `ctx`. When `scale < 1`, the
 *  backing surface is display-sized (`Math.round(img.width * scale)`) while
 *  all geometry stays in natural image-pixel space (M24). */
export function render(
  ctx: CanvasRenderingContext2D,
  img: CanvasImageSource & { width: number; height: number },
  annos: Anno[],
  scale = 1,
): void {
  ctx.save();
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, ctx.canvas?.width || img.width, ctx.canvas?.height || img.height);
  if (scale !== 1) ctx.setTransform(scale, 0, 0, scale, 0, 0);
  ctx.drawImage(img, 0, 0, img.width, img.height);
  for (const a of annos) drawAnno(ctx, img, a);
  ctx.restore();
}

/** Blit a pre-rendered `base` layer (display-scaled image + committed
 *  annotations) and draw only `extra` on top — a live drag/stroke then costs
 *  one 1:1 display-sized blit plus the active annotation. */
export function renderOver(
  ctx: CanvasRenderingContext2D,
  base: CanvasImageSource,
  img: CanvasImageSource & { width: number; height: number },
  extra: Anno[],
  scale = 1,
): void {
  ctx.save();
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, ctx.canvas?.width || img.width, ctx.canvas?.height || img.height);
  ctx.drawImage(base, 0, 0);
  if (scale !== 1) ctx.setTransform(scale, 0, 0, scale, 0, 0);
  for (const a of extra) drawAnno(ctx, img, a);
  ctx.restore();
}

/** Incrementally composite a highlight stroke via `mask` onto `ctx` above `base`. */
export function compositeHighlight(
  ctx: CanvasRenderingContext2D,
  base: CanvasImageSource,
  mask: HTMLCanvasElement,
  cw: number,
  ch: number,
): void {
  ctx.save();
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, cw, ch);
  ctx.drawImage(base, 0, 0);
  ctx.globalAlpha = 0.4;
  ctx.globalCompositeOperation = 'multiply';
  ctx.drawImage(mask, 0, 0);
  ctx.restore();
}

/** Blit a pre-rendered `base` layer and draw one moved annotation translated by
 *  `(dx, dy)` in image-pixel space without reallocating freehand point arrays. */
export function renderMoved(
  ctx: CanvasRenderingContext2D,
  base: CanvasImageSource,
  img: CanvasImageSource & { width: number; height: number },
  moved: Anno,
  dx: number,
  dy: number,
  scale = 1,
): void {
  ctx.save();
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, ctx.canvas?.width || img.width, ctx.canvas?.height || img.height);
  ctx.drawImage(base, 0, 0);
  ctx.setTransform(scale, 0, 0, scale, dx * scale, dy * scale);
  drawAnno(ctx, img, moved);
  ctx.restore();
}

/** Incrementally rasterize newly appended segments of a freehand path onto
 *  `ctx` (opaque strokes directly, or highlight strokes onto an offscreen mask). */
export function drawPathSegment(
  ctx: CanvasRenderingContext2D,
  a: Anno,
  fromIdx: number,
  scale = 1,
  opts: { lineWidth?: number } = {},
): void {
  const pts = a.points;
  if (!pts || pts.length < 2) return;
  const start = Math.max(0, fromIdx - 1);
  if (start >= pts.length - 1) return;
  ctx.save();
  if (scale !== 1) ctx.setTransform(scale, 0, 0, scale, 0, 0);
  ctx.strokeStyle = a.color;
  ctx.lineWidth = opts.lineWidth ?? a.stroke;
  ctx.lineJoin = 'round';
  ctx.lineCap = 'round';
  ctx.beginPath();
  ctx.moveTo(pts[start].x, pts[start].y);
  for (let i = start + 1; i < pts.length; i++) ctx.lineTo(pts[i].x, pts[i].y);
  ctx.stroke();
  ctx.restore();
}

export function drawPenSegment(
  ctx: CanvasRenderingContext2D,
  a: Anno,
  fromIdx: number,
  scale = 1,
): void {
  drawPathSegment(ctx, a, fromIdx, scale);
}

/** Word-wrap text into lines fitting `maxW` image px (matching textarea wrap). */
export function wrapTextLines(
  ctx: CanvasRenderingContext2D,
  text: string,
  maxW?: number,
): string[] {
  const rawLines = text.split('\n');
  if (!maxW || maxW <= 0) return rawLines;
  const out: string[] = [];
  for (const para of rawLines) {
    if (!para || ctx.measureText(para).width <= maxW) {
      out.push(para);
      continue;
    }
    let cur = '';
    const tokens = para.split(/(\s+)/);
    for (const tok of tokens) {
      if (!tok) continue;
      if (ctx.measureText(cur + tok).width <= maxW) {
        cur += tok;
      } else if (cur) {
        out.push(cur.trimEnd());
        cur = tok.trimStart();
        while (cur && ctx.measureText(cur).width > maxW) {
          let cut = cur.length - 1;
          while (cut > 1 && ctx.measureText(cur.slice(0, cut)).width > maxW) cut--;
          out.push(cur.slice(0, cut));
          cur = cur.slice(cut);
        }
      } else {
        let rest = tok;
        while (rest && ctx.measureText(rest).width > maxW) {
          let cut = rest.length - 1;
          while (cut > 1 && ctx.measureText(rest.slice(0, cut)).width > maxW) cut--;
          out.push(rest.slice(0, cut));
          rest = rest.slice(cut);
        }
        cur = rest;
      }
    }
    if (cur || out.length === 0) out.push(cur);
  }
  return out;
}

// Committing and rendering must agree on font, wrapping and line height.
function measureTextBlock(ctx: CanvasRenderingContext2D, a: Anno) {
  ctx.font = `600 ${a.font}px ui-sans-serif, system-ui, sans-serif`;
  const lines = wrapTextLines(ctx, a.text ?? '', a.maxW);
  let width = 0;
  for (const line of lines) width = Math.max(width, ctx.measureText(line).width);
  return { lines, width, lh: a.font * 1.25 };
}

export function fitTextInImage(ctx: CanvasRenderingContext2D, img: { width: number; height: number }, a: Anno): Anno {
  const maxW = Math.max(80, Math.min(img.width - 8, a.maxW ?? img.width - 8));
  const text = { ...a, maxW };
  ctx.save();
  try {
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    const { lines, width, lh } = measureTextBlock(ctx, text);
    const x = Math.max(4, Math.min(a.x1, img.width - width - 4));
    const y = Math.max(4, Math.min(a.y1, img.height - lh * lines.length - 4));
    return moveAnno(text, x - a.x1, y - a.y1);
  } finally { ctx.restore(); }
}

function drawAnno(
  ctx: CanvasRenderingContext2D,
  img: CanvasImageSource & { width: number; height: number },
  a: Anno,
): void {
  ctx.save();
  ctx.strokeStyle = a.color;
  ctx.fillStyle = a.color;
  ctx.lineWidth = a.stroke;
  ctx.lineJoin = 'round';
  ctx.lineCap = 'round';
  const { x, y, w, h } = norm(a);
  switch (a.tool) {
    case 'rect':
      ctx.strokeRect(x, y, w, h);
      break;
    case 'ellipse':
      ctx.beginPath();
      ctx.ellipse(x + w / 2, y + h / 2, w / 2, h / 2, 0, 0, Math.PI * 2);
      ctx.stroke();
      break;
    case 'line':
      ctx.beginPath();
      ctx.moveTo(a.x1, a.y1);
      ctx.lineTo(a.x2, a.y2);
      ctx.stroke();
      break;
    case 'arrow': {
      drawArrow(ctx, a);
      break;
    }
    case 'pen':
    case 'highlight': {
      const pts = a.points ?? [];
      if (pts.length < 2) break;
      if (a.tool === 'highlight') {
        ctx.globalAlpha = 0.4;
        ctx.globalCompositeOperation = 'multiply';
        ctx.lineWidth = Math.max(a.stroke * 4, 14);
      }
      ctx.beginPath();
      ctx.moveTo(pts[0].x, pts[0].y);
      for (const p of pts.slice(1)) ctx.lineTo(p.x, p.y);
      ctx.stroke();
      break;
    }
    case 'text': {
      const { lines, width: maxW, lh } = measureTextBlock(ctx, a);
      ctx.textBaseline = 'top';
      // Subtle contrast halo so text reads on any background.
      textBoxes.set(a.id, { x: a.x1, y: a.y1, w: maxW, h: lh * lines.length });
      ctx.lineWidth = Math.max(3, a.font / 6);
      ctx.strokeStyle = a.color === '#ffffff' ? 'rgba(0,0,0,.75)' : 'rgba(255,255,255,.85)';
      lines.forEach((line, i) => {
        ctx.strokeText(line, a.x1, a.y1 + i * lh);
        ctx.fillText(line, a.x1, a.y1 + i * lh);
      });
      break;
    }
    case 'pixelate': {
      if (w < 2 || h < 2) break;
      // Mosaic: draw the covered region through a tiny offscreen canvas.
      const block = Math.max(8, Math.round(Math.max(w, h) / 24));
      const tw = Math.max(1, Math.round(w / block));
      const th = Math.max(1, Math.round(h / block));
      // One reused scratch canvas — a fresh element per pixelate per frame
      // churned GPU-backed allocations during drags (S-review).
      const off = pixelScratch();
      off.width = tw;
      off.height = th;
      const octx = off.getContext('2d');
      if (!octx) break;
      octx.imageSmoothingEnabled = true;
      octx.drawImage(img, x, y, w, h, 0, 0, tw, th);
      ctx.imageSmoothingEnabled = false;
      ctx.drawImage(off, 0, 0, tw, th, x, y, w, h);
      ctx.imageSmoothingEnabled = true;
      break;
    }
    case 'badge': {
      const r = badgeRadius(a);
      ctx.beginPath();
      ctx.arc(a.x1, a.y1, r, 0, Math.PI * 2);
      ctx.fill();
      ctx.font = `700 ${Math.round(r)}px ui-sans-serif, system-ui, sans-serif`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillStyle = a.color === '#ffffff' || a.color === '#ffe629' ? '#1c2024' : '#ffffff';
      ctx.fillText(String(a.n ?? 1), a.x1, a.y1 + r * 0.05);
      break;
    }
  }
  ctx.restore();
}

function drawArrow(ctx: CanvasRenderingContext2D, a: Anno): void {
  const dx = a.x2 - a.x1;
  const dy = a.y2 - a.y1;
  const len = Math.hypot(dx, dy);
  if (len < 1) return;
  const head = Math.max(12, a.stroke * 3.5);
  const angle = Math.atan2(dy, dx);
  // Shaft stops where the head begins so the tip stays sharp.
  const bx = a.x2 - Math.cos(angle) * head * 0.8;
  const by = a.y2 - Math.sin(angle) * head * 0.8;
  ctx.beginPath();
  ctx.moveTo(a.x1, a.y1);
  ctx.lineTo(bx, by);
  ctx.stroke();
  ctx.beginPath();
  ctx.moveTo(a.x2, a.y2);
  ctx.lineTo(a.x2 - head * Math.cos(angle - Math.PI / 7), a.y2 - head * Math.sin(angle - Math.PI / 7));
  ctx.lineTo(a.x2 - head * Math.cos(angle + Math.PI / 7), a.y2 - head * Math.sin(angle + Math.PI / 7));
  ctx.closePath();
  ctx.fill();
}

export function isResizable(a: Anno): boolean {
  return a.tool !== 'text' && a.tool !== 'badge' && !a.points;
}

/** Selection chrome: dashed bbox + corner handles for resizable shapes. */
export function drawSelection(ctx: CanvasRenderingContext2D, a: Anno, scale = 1): void {
  const b = bounds(a);
  const inv = scale > 0 ? 1 / scale : 1;
  ctx.save();
  if (scale !== 1) ctx.setTransform(scale, 0, 0, scale, 0, 0);
  ctx.strokeStyle = '#0090ff';
  ctx.lineWidth = 1.5 * inv;
  ctx.setLineDash([6 * inv, 4 * inv]);
  ctx.strokeRect(b.x - 4, b.y - 4, b.w + 8, b.h + 8);
  ctx.setLineDash([]);
  if (isResizable(a)) {
    ctx.fillStyle = '#0090ff';
    const hs = 8 * inv;
    const half = hs / 2;
    for (const [hx, hy] of corners(b)) {
      ctx.fillRect(hx - half, hy - half, hs, hs);
    }
  }
  ctx.restore();
}

// ── Geometry / hit-testing ───────────────────────────────────────────────────

export function bounds(a: Anno): { x: number; y: number; w: number; h: number } {
  if (a.tool === 'text') {
    const t = textBoxes.get(a.id);
    if (t) return t;
    const lines = (a.text ?? '').split('\n');
    return { x: a.x1, y: a.y1, w: a.font * 6, h: a.font * 1.25 * lines.length };
  }
  if (a.tool === 'badge') {
    const r = badgeRadius(a);
    return { x: a.x1 - r, y: a.y1 - r, w: r * 2, h: r * 2 };
  }
  if ((a.tool === 'pen' || a.tool === 'highlight') && a.points?.length) {
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    for (const p of a.points) {
      minX = Math.min(minX, p.x);
      minY = Math.min(minY, p.y);
      maxX = Math.max(maxX, p.x);
      maxY = Math.max(maxY, p.y);
    }
    return { x: minX, y: minY, w: maxX - minX, h: maxY - minY };
  }
  return norm(a);
}

function corners(b: { x: number; y: number; w: number; h: number }): [number, number][] {
  return [
    [b.x - 4, b.y - 4],
    [b.x + b.w + 4, b.y - 4],
    [b.x - 4, b.y + b.h + 4],
    [b.x + b.w + 4, b.y + b.h + 4],
  ];
}

/** Which resize corner (0..3) of the selection is under (x,y), if any. */
export function hitHandle(a: Anno, x: number, y: number): number | null {
  if (!isResizable(a)) return null;
  const b = bounds(a);
  const cs = corners(b);
  for (let i = 0; i < cs.length; i++) {
    if (Math.abs(x - cs[i][0]) <= HANDLE_HIT && Math.abs(y - cs[i][1]) <= HANDLE_HIT) return i;
  }
  return null;
}

/** Topmost annotation under (x,y) — expanded bbox hit, newest first. */
export function hitTest(annos: Anno[], x: number, y: number): Anno | null {
  for (let i = annos.length - 1; i >= 0; i--) {
    const b = bounds(annos[i]);
    const pad = Math.max(6, annos[i].stroke);
    if (x >= b.x - pad && x <= b.x + b.w + pad && y >= b.y - pad && y <= b.y + b.h + pad) {
      return annos[i];
    }
  }
  return null;
}

export function moveAnno(a: Anno, dx: number, dy: number): Anno {
  const moved: Anno = { ...a, x1: a.x1 + dx, y1: a.y1 + dy, x2: a.x2 + dx, y2: a.y2 + dy };
  if (a.points) moved.points = a.points.map((p) => ({ x: p.x + dx, y: p.y + dy }));
  return moved;
}

/** Resize by dragging corner `handle` to (x,y). Point-based and single-point
 *  tools (pen paths keep their shape) just move instead. */
export function resizeAnno(a: Anno, handle: number, x: number, y: number): Anno {
  if (a.tool === 'text' || a.tool === 'badge' || a.points) return a;
  const b = norm(a);
  let { x: nx, y: ny } = b;
  let nw = b.w;
  let nh = b.h;
  if (handle === 0 || handle === 2) {
    nw = b.x + b.w - x;
    nx = x;
  } else {
    nw = x - b.x;
  }
  if (handle === 0 || handle === 1) {
    nh = b.y + b.h - y;
    ny = y;
  } else {
    nh = y - b.y;
  }
  if (nw < 4 || nh < 4) return a;
  return { ...a, x1: nx, y1: ny, x2: nx + nw, y2: ny + nh };
}

let scratch: HTMLCanvasElement | null = null;
function pixelScratch(): HTMLCanvasElement {
  return (scratch ??= document.createElement('canvas'));
}

// ── Export ───────────────────────────────────────────────────────────────────

/** Stable fingerprint of an annotation list: the editor skips the flatten +
 *  upload entirely when nothing changed since the last successful save (a
 *  select-click, an undo+redo back to the same state). FNV-1a over the JSON. */
export function annosHash(annos: Anno[]): string {
  const s = JSON.stringify(annos);
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return `${s.length.toString(36)}-${(h >>> 0).toString(36)}`;
}

/** The save gate the editor runs before every flatten + upload: the new
 *  fingerprint when `annos` differ from what was last saved, else `null`
 *  (nothing to encode, nothing to send). Pure so the "unchanged → zero
 *  uploads" rule is unit-tested (unit/snipSaveGate.test.ts). */
export function uploadNeeded(annos: Anno[], savedHash: string): string | null {
  const hash = annosHash(annos);
  return hash === savedHash ? null : hash;
}

const ENCODE_TIMEOUT_MS = 10_000;
let encoder: Worker | null = null;
let encoderBroken = false;
let encodeSeq = 0;
let encodeTail: Promise<void> = Promise.resolve();
const pendingEncodes = new Map<number, { resolve: (b: Blob) => void; reject: (e: Error) => void }>();

export function _resetEncoderForTests(): void {
  encoder?.terminate();
  encoder = null;
  encoderBroken = false;
  pendingEncodes.clear();
  encodeTail = Promise.resolve();
}

function enqueueEncode<T>(fn: () => Promise<T>): Promise<T> {
  const run = encodeTail.then(fn, fn);
  encodeTail = run.then(
    () => {},
    () => {},
  );
  return run;
}

/** Test-only inspection of leaked pending worker encodes. */
export function _pendingEncodeCount(): number {
  return pendingEncodes.size;
}

function encodeWorker(): Worker | null {
  if (encoderBroken) return null;
  if (typeof Worker === 'undefined' || typeof OffscreenCanvas === 'undefined') return null;
  if (typeof createImageBitmap === 'undefined') return null;
  if (encoder) return encoder;
  try {
    encoder = new Worker(new URL('./encode.worker.ts', import.meta.url), { type: 'module' });
  } catch {
    encoderBroken = true;
    return null;
  }
  encoder.onmessage = (e: MessageEvent<{ id: number; blob?: Blob; error?: string }>) => {
    const p = pendingEncodes.get(e.data.id);
    if (!p) return;
    pendingEncodes.delete(e.data.id);
    if (e.data.blob) p.resolve(e.data.blob);
    else p.reject(new Error(e.data.error ?? 'PNG encode failed'));
  };
  encoder.onerror = () => {
    // A worker that can't start (CSP, old engine) degrades to the main thread.
    encoderBroken = true;
    for (const p of pendingEncodes.values()) p.reject(new Error('encode worker failed'));
    pendingEncodes.clear();
    encoder?.terminate();
    encoder = null;
  };
  return encoder;
}

function encodeOnMain(canvas: HTMLCanvasElement): Promise<Blob> {
  return new Promise((resolve, reject) => {
    canvas.toBlob(
      (b) => (b ? resolve(b) : reject(new Error('PNG encode failed'))),
      'image/png',
    );
  });
}

/** Flatten image + annotations to a PNG blob at natural resolution. The draw
 *  happens here; the PNG encode runs in a worker (OffscreenCanvas
 *  `convertToBlob`) when available, else falls back to `canvas.toBlob`.
 *  Encodes are serialized and the temporary full-res canvas is zeroed in
 *  `finally` so large surfaces are released promptly. */
export function flatten(
  img: CanvasImageSource & { width: number; height: number },
  annos: Anno[],
): Promise<Blob> {
  return enqueueEncode(async () => {
    const canvas = document.createElement('canvas');
    canvas.width = img.width;
    canvas.height = img.height;
    try {
      const ctx = canvas.getContext('2d');
      if (!ctx) throw new Error('canvas 2d context unavailable');
      render(ctx, img, annos);
      const w = encodeWorker();
      if (!w) return await encodeOnMain(canvas);
      let bitmap: ImageBitmap | null = null;
      try {
        bitmap = await createImageBitmap(canvas);
        const id = ++encodeSeq;
        return await new Promise<Blob>((resolve, reject) => {
          const timer = setTimeout(() => {
            if (!pendingEncodes.delete(id)) return;
            encoder?.terminate();
            encoder = null;
            reject(new Error('PNG encode timed out'));
          }, ENCODE_TIMEOUT_MS);
          pendingEncodes.set(id, {
            resolve: (b) => { clearTimeout(timer); resolve(b); },
            reject: (e) => { clearTimeout(timer); reject(e); },
          });
          try {
            w.postMessage({ id, bitmap }, [bitmap!]);
            bitmap = null;
            // Release main-thread full-res surface immediately after transfer.
            canvas.width = 0;
            canvas.height = 0;
          } catch (err) {
            clearTimeout(timer);
            pendingEncodes.delete(id);
            bitmap?.close?.();
            bitmap = null;
            reject(err instanceof Error ? err : new Error(String(err)));
          }
        });
      } catch {
        bitmap?.close?.();
        if (canvas.width === 0 || canvas.height === 0) {
          canvas.width = img.width;
          canvas.height = img.height;
          const retryCtx = canvas.getContext('2d');
          if (!retryCtx) throw new Error('canvas 2d context unavailable');
          render(retryCtx, img, annos);
        }
        return await encodeOnMain(canvas);
      }
    } finally {
      canvas.width = 0;
      canvas.height = 0;
    }
  });
}

export function renderCache(
  existing: HTMLCanvasElement | null,
  reuse: boolean,
  image: HTMLImageElement,
  list: Anno[],
  cw: number,
  ch: number,
  scale: number,
): HTMLCanvasElement | null {
  if (existing && reuse && existing.width === cw && existing.height === ch) return existing;
  const c = existing ?? document.createElement('canvas');
  c.width = cw;
  c.height = ch;
  const bctx = c.getContext('2d');
  if (!bctx) return null;
  render(bctx, image, list, scale);
  return c;
}
