type Edges = Pick<DOMRectReadOnly, 'left' | 'right' | 'top' | 'bottom'>;

/** Bounds and row use visual coordinates, before any fixed-container offset. */
export function placeSubmenu(bounds: Edges, row: Edges, width: number, height: number, rtl: boolean) {
  const { left, top, right, bottom } = bounds;
  const after = row.right + 2;
  const before = row.left - 2 - width;
  const fitsLeft = before >= left;
  const fitsRight = after + width <= right;
  const useLeft = rtl ? fitsLeft || !fitsRight : fitsLeft && !fitsRight;
  let maxHeight = Math.max(0, bottom - top);
  let y = row.top - 4;
  if (!fitsRight && !fitsLeft) {
    // Clamping x alone can put a child action under the pointer between
    // hovering and clicking its parent. Leave the row clear, and scroll
    // inside the larger space if the list cannot fit in full.
    const above = Math.max(0, row.top - top);
    const below = Math.max(0, bottom - row.bottom);
    const down = height <= below || below >= above;
    maxHeight = Math.min(maxHeight, down ? below : above);
    y = down ? row.bottom : row.top - Math.min(height, maxHeight);
  }
  return {
    x: Math.max(left, Math.min(useLeft ? before : after, right - width)),
    y: Math.max(top, Math.min(y, bottom - Math.min(height, maxHeight))),
    maxHeight,
  };
}
