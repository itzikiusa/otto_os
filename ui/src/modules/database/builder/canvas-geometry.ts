// Where the builder canvas draws things: card handles, edge curves and the
// scrollable content size. Pure functions over the cards' current positions.

import { OPS } from './sql-builder';
import type { CanvasEdge, CardTable } from './canvas-model';

export const CARD_W = 236;
export const HEADER_H = 30;
export const ROW_H = 22;
export const BODY_PAD = 4;
export const BODY_MAX_H = 264; // matches .node-body max-height (≈12 columns, then scroll)

type Side = 'l' | 'r';

/** A card's drawn height (a card still loading its columns counts as full). */
export const cardH = (t: Pick<CardTable, 'columns'>): number => HEADER_H + Math.min(BODY_MAX_H, (t.columns?.length ?? 99) * ROW_H + BODY_PAD * 2);

/** Where a new card goes: the first slot (four columns, rows 40 px apart, from
 *  `origin` — the scrolled view) whose full-height box keeps a gap to every
 *  placed card, using their real heights (#167). */
export function freeSlot(placed: { x: number; y: number; h: number }[], origin = { x: 0, y: 0 }): { x: number; y: number } {
  const GAP = 16;
  const h = HEADER_H + BODY_MAX_H;
  const hits = (x: number, y: number): boolean =>
    placed.some((p) => x < p.x + CARD_W + GAP && p.x < x + CARD_W + GAP && y < p.y + p.h + GAP && p.y < y + h + GAP);
  for (let row = 0; ; row++) {
    for (let c = 0; c < 4; c++) {
      const x = origin.x + 24 + c * (CARD_W + 56);
      const y = origin.y + 20 + row * 40;
      if (!hits(x, y)) return { x, y };
    }
  }
}

export function bezier(x1: number, y1: number, s1: Side, x2: number, y2: number, s2: Side): string {
  const k = Math.max(40, Math.abs(x2 - x1) / 2);
  const c1x = s1 === 'r' ? x1 + k : x1 - k;
  const c2x = s2 === 'r' ? x2 + k : x2 - k;
  return `M ${x1} ${y1} C ${c1x} ${y1}, ${c2x} ${y2}, ${x2} ${y2}`;
}

/** Geometry over live card positions (`cardX`/`cardY` follow a drag) and each
 *  card body's measured height and scroll offset. */
export function canvasGeometry(
  cardX: (t: CardTable) => number,
  cardY: (t: CardTable) => number,
  bodyHeight: { get(uid: string): number | undefined },
  bodyScroll: { get(uid: string): number | undefined },
  /** The rows a card lists ("Show selected only" hides some). */
  shown: (t: CardTable) => { name: string }[] = (t) => t.columns ?? [],
) {
  const colIndex = (t: CardTable, col: string): number => Math.max(0, shown(t).findIndex((c) => c.name === col));
  function visibleBodyH(t: CardTable): number {
    const measured = bodyHeight.get(t.uid);
    if (measured && measured > 0) return measured;
    return Math.min(BODY_MAX_H, (t.columns?.length ?? 1) * ROW_H + BODY_PAD * 2);
  }
  /** A column's centre inside the body, before clamping to what is visible. */
  const rowMid = (t: CardTable, col: string): number => BODY_PAD + colIndex(t, col) * ROW_H + ROW_H / 2 - (bodyScroll.get(t.uid) ?? 0);
  function handleY(t: CardTable, col: string): number {
    const bodyTop = cardY(t) + HEADER_H;
    return Math.min(bodyTop + Math.max(2, visibleBodyH(t) - 2), Math.max(bodyTop + 2, bodyTop + rowMid(t, col)));
  }
  function isClamped(t: CardTable, col: string): boolean {
    const c = rowMid(t, col);
    return c < 0 || c > visibleBodyH(t);
  }
  const handleX = (t: CardTable, side: Side): number => (side === 'l' ? cardX(t) : cardX(t) + CARD_W);
  const sideFacing = (t: CardTable, otherX: number): Side => (otherX < cardX(t) + CARD_W / 2 ? 'l' : 'r');

  return {
    contentSize(tables: CardTable[]): { w: number; h: number } {
      let w = 700;
      let h = 260;
      for (const t of tables) {
        w = Math.max(w, cardX(t) + CARD_W + 60);
        h = Math.max(h, cardY(t) + HEADER_H + BODY_PAD * 2 + Math.min(BODY_MAX_H, (t.columns?.length ?? 1) * ROW_H) + 60);
      }
      return { w, h };
    },
    edgePaths(tables: CardTable[], edges: CanvasEdge[]) {
      const byUid = new Map(tables.map((t) => [t.uid, t]));
      return edges
        .map((e) => {
          const a = byUid.get(e.fromUid);
          const b = byUid.get(e.toUid);
          if (!a || !b) return null;
          const sa = sideFacing(a, cardX(b) + CARD_W / 2);
          const sb = sideFacing(b, cardX(a) + CARD_W / 2);
          const x1 = handleX(a, sa);
          const y1 = handleY(a, e.fromCol);
          const x2 = handleX(b, sb);
          const y2 = handleY(b, e.toCol);
          return {
            id: e.id,
            type: e.type,
            d: bezier(x1, y1, sa, x2, y2, sb),
            mx: (x1 + x2) / 2,
            my: (y1 + y2) / 2,
            offscreen: isClamped(a, e.fromCol) || isClamped(b, e.toCol),
            label: `${a.alias}.${e.fromCol} ${OPS[e.op ?? '='].label} ${b.alias}.${e.toCol}`,
          };
        })
        .filter((p): p is NonNullable<typeof p> => p !== null);
    },
    /** The edge being drawn, from a card handle to the pointer. */
    pendingPath(t: CardTable, side: Side, col: string, pt: { x: number; y: number }): string {
      const x1 = handleX(t, side);
      return bezier(x1, handleY(t, col), side, pt.x, pt.y, pt.x < x1 ? 'l' : 'r');
    },
  };
}
