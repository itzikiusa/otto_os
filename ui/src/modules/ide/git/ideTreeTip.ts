// Where the tree's tooltip goes: beside the pane, level with its row, never over the names
// above and below it.

interface Box { left: number; right: number; top: number; bottom: number }

const GAP = 6;
const EDGE = 8;
/** The narrowest the space beside the pane may be. */
const MIN_W = 180;
const MAX_W = 520;

export function tipPlacement(
  row: Box,
  pane: Box,
  view: { w: number; h: number },
  size: { w: number; h: number },
  rtl: boolean,
): { left: number; top: number; maxW: number } {
  const after = view.w - pane.right - GAP - EDGE, before = pane.left - GAP - EDGE;
  const right = rtl ? before < MIN_W && after >= MIN_W : after >= MIN_W || before < MIN_W;
  const room = right ? after : before;
  const clampTop = (y: number): number => Math.max(EDGE, Math.min(y, view.h - size.h - EDGE));
  // No room on either side (the pane fills the window): inside it, at its end.
  if (room < MIN_W) {
    const maxW = Math.min(MAX_W, view.w - 2 * EDGE);
    return { left: Math.max(EDGE, view.w - EDGE - Math.min(size.w || maxW, maxW)), top: clampTop(row.bottom + GAP), maxW };
  }
  const maxW = Math.min(MAX_W, room);
  return { left: right ? pane.right + GAP : pane.left - GAP - Math.min(size.w || maxW, maxW), top: clampTop(row.top), maxW };
}
