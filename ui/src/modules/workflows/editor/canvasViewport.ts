// Pure viewport culling & focus-pan geometry helpers for EditorCanvas.
import type { WorkflowEdge, WorkflowNode } from '../../../lib/api/types';
import { CARD_H, CARD_W } from './autoLayout.ts';

export interface WorldBounds {
  minX: number;
  maxX: number;
  minY: number;
  maxY: number;
}

export function worldViewportBounds(
  tx: number,
  ty: number,
  zoom: number,
  viewW: number,
  viewH: number,
  pad = 320,
): WorldBounds {
  const z = Math.max(0.05, zoom);
  return {
    minX: -tx / z - pad,
    maxX: (viewW - tx) / z + pad,
    minY: -ty / z - pad,
    maxY: (viewH - ty) / z + pad,
  };
}

export function isNodeInBounds(pos: { x: number; y: number }, bounds: WorldBounds): boolean {
  return (
    pos.x + CARD_W >= bounds.minX &&
    pos.x <= bounds.maxX &&
    pos.y + CARD_H >= bounds.minY &&
    pos.y <= bounds.maxY
  );
}

export function edgeWorldBounds(a: { x: number; y: number }, b: { x: number; y: number }): WorldBounds {
  const x1 = a.x + CARD_W / 2;
  const y1 = a.y + CARD_H;
  const x2 = b.x + CARD_W / 2;
  const y2 = b.y;
  const dy = Math.max(30, Math.abs(y2 - y1) / 2);
  return {
    minX: Math.min(x1, x2) - 80,
    maxX: Math.max(x1, x2) + 80,
    minY: Math.min(y1, y2) - Math.min(dy, 80),
    maxY: Math.max(y1, y2) + Math.min(dy, 80),
  };
}

export function isBoxInBounds(box: WorldBounds, bounds: WorldBounds): boolean {
  return (
    box.maxX >= bounds.minX &&
    box.minX <= bounds.maxX &&
    box.maxY >= bounds.minY &&
    box.minY <= bounds.maxY
  );
}

/** Adjust `(tx, ty)` minimally so `box` is inside the visible viewport with
 *  `margin` screen pixels of breathing room; returns `null` if already visible. */
export function panToRevealBox(
  tx: number,
  ty: number,
  zoom: number,
  viewW: number,
  viewH: number,
  box: WorldBounds,
  margin = 36,
): { tx: number; ty: number } | null {
  const sx1 = box.minX * zoom + tx;
  const sx2 = box.maxX * zoom + tx;
  const sy1 = box.minY * zoom + ty;
  const sy2 = box.maxY * zoom + ty;
  const boxW = sx2 - sx1;
  const boxH = sy2 - sy1;
  let nextTx = tx;
  let nextTy = ty;

  if (boxW + margin * 2 >= viewW) {
    if (sx1 > margin || sx2 < viewW - margin) {
      nextTx = Math.round(viewW / 2 - ((box.minX + box.maxX) / 2) * zoom);
    }
  } else if (sx1 < margin) {
    nextTx = Math.round(tx + (margin - sx1));
  } else if (sx2 > viewW - margin) {
    nextTx = Math.round(tx - (sx2 - (viewW - margin)));
  }

  if (boxH + margin * 2 >= viewH) {
    if (sy1 > margin || sy2 < viewH - margin) {
      nextTy = Math.round(viewH / 2 - ((box.minY + box.maxY) / 2) * zoom);
    }
  } else if (sy1 < margin) {
    nextTy = Math.round(ty + (margin - sy1));
  } else if (sy2 > viewH - margin) {
    nextTy = Math.round(ty - (sy2 - (viewH - margin)));
  }

  if (nextTx === tx && nextTy === ty) return null;
  return { tx: nextTx, ty: nextTy };
}

/** "yes" / "no" for a condition/check's `== true` / `== false` edge, else the expression's start. */
/** A branching step's Yes / No conditions: a condition returns `result`; a
 *  check returns `verdict` ("achieved" only when every criterion is met and
 *  any final review passed). */
export const BRANCH_CONDITIONS: Record<string, readonly [yes: string, no: string]> = {
  condition: ['result == true', 'result == false'],
  check: ['verdict == "achieved"', 'verdict != "achieved"'],
};

/** "yes" / "no" when `c` is `kind`'s branch condition (an `output.` prefix allowed), else null. */
export function branchSide(kind: string | undefined, c: string): 'yes' | 'no' | null {
  const pair = kind ? BRANCH_CONDITIONS[kind] : undefined;
  const t = c.replace(/\s+/g, ' ').trim().replace(/^output\./, '');
  return !pair ? null : t === pair[0] ? 'yes' : t === pair[1] ? 'no' : null;
}

export function edgeConditionPill(source: WorkflowNode | undefined, c: string): string {
  const t = c.replace(/\s+/g, ' ').trim();
  return branchSide(source?.kind, t) ?? (t.length > 24 ? `${t.slice(0, 23)}…` : t);
}

/** Precompute every target node that `fromId` cannot connect to (self, trigger, duplicate, or cycle ancestor). */
export function computeForbiddenTargets(
  nodes: readonly WorkflowNode[],
  edges: readonly WorkflowEdge[],
  fromId: string,
): Set<string> {
  const forbidden = new Set<string>([fromId]);
  for (const n of nodes) {
    if (n.kind === 'manual_trigger') forbidden.add(n.id);
  }
  const rev = new Map<string, string[]>();
  for (const e of edges) {
    if (e.source === fromId) forbidden.add(e.target);
    let parents = rev.get(e.target);
    if (!parents) { parents = []; rev.set(e.target, parents); }
    parents.push(e.source);
  }
  const seen = new Set<string>([fromId]);
  const queue: string[] = [fromId];
  for (let q = 0; q < queue.length; q++) {
    const parents = rev.get(queue[q]);
    if (!parents) continue;
    for (const p of parents) {
      if (!seen.has(p)) {
        seen.add(p);
        forbidden.add(p);
        queue.push(p);
      }
    }
  }
  return forbidden;
}

/** Arrow-key travel between cards (a focused card, not the canvas): Up/Down
 *  to the nearest card in the row above/below, Left/Right along the row. The
 *  "Not connected" row is the last row. Null at an edge. */
export function neighbourNode(
  layout: { layers: readonly string[][]; loose: readonly string[]; pos: Record<string, { x: number; y: number }> },
  id: string,
  key: 'ArrowUp' | 'ArrowDown' | 'ArrowLeft' | 'ArrowRight',
): string | null {
  const rows = layout.loose.length ? [...layout.layers, layout.loose] : layout.layers;
  const r = rows.findIndex((row) => row.includes(id));
  if (r < 0) return null;
  const row = rows[r];
  const i = row.indexOf(id);
  if (key === 'ArrowLeft') return row[i - 1] ?? null;
  if (key === 'ArrowRight') return row[i + 1] ?? null;
  const next = rows[key === 'ArrowUp' ? r - 1 : r + 1];
  if (!next?.length) return null;
  const x = layout.pos[id]?.x ?? 0;
  let best = next[0];
  for (const c of next) if (Math.abs((layout.pos[c]?.x ?? 0) - x) < Math.abs((layout.pos[best]?.x ?? 0) - x)) best = c;
  return best;
}
