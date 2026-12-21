// Reader text-scale control and anchor-based reading position preservation
// (OT-23.22). Keeps the user anchored on the exact visible paragraph/heading
// when changing text scale, and never applies a stale anchor across pages.

import { safeJsonParseObject } from '../../lib/safeJson.ts';

export const READER_SCALE_MIN = 80;
export const READER_SCALE_MAX = 160;
export const READER_SCALE_STEP = 10;
export const READER_SCALE_DEFAULT = 100;

const SCALE_STORAGE_KEY = 'otto_browser_reader_scale_v1';

export function clampReaderScale(percent: number): number {
  if (!Number.isFinite(percent)) return READER_SCALE_DEFAULT;
  const snapped = Math.round(percent / READER_SCALE_STEP) * READER_SCALE_STEP;
  return Math.max(READER_SCALE_MIN, Math.min(READER_SCALE_MAX, snapped));
}

export function loadSavedReaderScale(): number {
  if (typeof localStorage === 'undefined') return READER_SCALE_DEFAULT;
  try {
    const raw = localStorage.getItem(SCALE_STORAGE_KEY);
    const parsed = safeJsonParseObject<{ scale?: number }>(raw, {});
    return typeof parsed.scale === 'number' ? clampReaderScale(parsed.scale) : READER_SCALE_DEFAULT;
  } catch {
    return READER_SCALE_DEFAULT;
  }
}

export function saveReaderScale(percent: number): number {
  const clamped = clampReaderScale(percent);
  if (typeof localStorage !== 'undefined') {
    try {
      localStorage.setItem(SCALE_STORAGE_KEY, JSON.stringify({ scale: clamped }));
    } catch {
      /* ignore quota / private mode */
    }
  }
  return clamped;
}

export interface BlockGeometry {
  index: number;
  /** Block's vertical offset relative to the scroll container's scroll content top. */
  offsetTop: number;
  height: number;
  textPreview?: string;
}

export interface ReadingPositionAnchor {
  sourceUrl: string;
  blockIndex: number;
  /** Fractional offset (0..1) into the anchored block at the top of the viewport. */
  intraBlockRatio: number;
  /** Signed offset above the first block when `scrollTop < chosen.offsetTop`
   *  (e.g. `scrollTop === 0` above a header/title), so scaling never jumps past
   *  the top of the article (OT-23.22). */
  aboveBlockOffsetPx: number;
  scrollTopBefore: number;
  textPreview: string;
}

/** Capture the top visible reading block and its intra-block fractional offset
 *  before changing text scale (OT-23.22). Preserves the exact offset above the
 *  first block when `scrollTop < blocks[0].offsetTop` (including `scrollTop=0`). */
export function captureReadingPositionAnchor(
  blocks: readonly BlockGeometry[],
  scrollTop: number,
  sourceUrl: string,
): ReadingPositionAnchor | null {
  if (!sourceUrl || blocks.length === 0) return null;
  const safeTop = Math.max(0, Number.isFinite(scrollTop) ? scrollTop : 0);

  let chosen = blocks[0];
  for (const b of blocks) {
    const bottom = b.offsetTop + Math.max(1, b.height);
    if (bottom > safeTop + 2) {
      chosen = b;
      break;
    }
    chosen = b;
  }

  const height = Math.max(1, chosen.height);
  const signedDelta = safeTop - chosen.offsetTop;
  const aboveBlockOffsetPx = signedDelta < 0 ? signedDelta : 0;
  const intraBlockRatio = signedDelta > 0 ? Math.max(0, Math.min(1, signedDelta / height)) : 0;

  return {
    sourceUrl,
    blockIndex: chosen.index,
    intraBlockRatio,
    aboveBlockOffsetPx,
    scrollTopBefore: safeTop,
    textPreview: (chosen.textPreview ?? '').slice(0, 80),
  };
}

/** Compute the new `scrollTop` after text-scale reflow so the user remains on
 *  the exact same reading block and line ratio — and preserves `scrollTop=0` /
 *  above-first-block offset without jumping down (OT-23.22). */
export function computeRestoredScrollTop(
  blocksAfterScale: readonly BlockGeometry[],
  anchor: ReadingPositionAnchor | null,
  activePageUrl: string,
  fallbackScrollTop = 0,
): number {
  if (!anchor || anchor.sourceUrl !== activePageUrl || blocksAfterScale.length === 0) {
    return Math.max(0, fallbackScrollTop);
  }
  if (anchor.scrollTopBefore <= 1) {
    return 0;
  }
  const match =
    blocksAfterScale.find((b) => b.index === anchor.blockIndex) ??
    blocksAfterScale[Math.min(anchor.blockIndex, blocksAfterScale.length - 1)];
  if (!match) return Math.max(0, fallbackScrollTop);
  if (anchor.aboveBlockOffsetPx < 0) {
    return Math.max(0, Math.round(match.offsetTop + anchor.aboveBlockOffsetPx));
  }
  return Math.max(0, Math.round(match.offsetTop + anchor.intraBlockRatio * Math.max(1, match.height)));
}

/** Read block geometry from a live DOM scroll container + article root. */
export function measureArticleBlocks(container: HTMLElement, article: HTMLElement): BlockGeometry[] {
  const containerRect = container.getBoundingClientRect();
  const scrollTop = container.scrollTop;
  const children = Array.from(article.children).filter(
    (el): el is HTMLElement => el instanceof HTMLElement,
  );
  return children.map((el, index) => {
    const r = el.getBoundingClientRect();
    return {
      index,
      offsetTop: r.top - containerRect.top + scrollTop,
      height: Math.max(1, r.height),
      textPreview: (el.textContent ?? '').trim().slice(0, 80),
    };
  });
}
