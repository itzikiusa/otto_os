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

/** Edges have a named output scope. A missing or malformed verdict must
 *  leave both successors inactive, including the negative branch. */
export const BRANCH_CONDITIONS: Record<string, readonly [yes: string, no: string]> = {
  condition: ['output.result == true', 'output.result == false'],
  check: ['output.verdict == "achieved"', 'output.verdict == "continue" || output.verdict == "blocked"'],
};

export function branchSide(kind: string | undefined, c: string): 'yes' | 'no' | null {
  const pair = kind ? BRANCH_CONDITIONS[kind] : undefined;
  const t = c.replace(/\s+/g, ' ').trim();
  return !pair ? null : t === pair[0] ? 'yes' : t === pair[1] ? 'no' : null;
}

/** The editor used to insert these expressions. Never migrate a saved rule
 *  automatically — the author must confirm which scope they meant. */
export function needsEdgeReview(c: string): boolean {
  return /^\s*(?:result|verdict|all_met|exit_code|outcome|blocking\.length|approved)\s*(?:==|!=|$)/.test(c)
    || /^\s*output\.verdict\s*!=\s*["']achieved["']\s*$/.test(c);
}

export function edgeSuggestions(kind?: string, routeRejection = false): string[] {
  switch (kind) {
    case 'condition': return [];
    case 'check': return ['output.all_met == true'];
    case 'script': return ['output.exit_code == 0', 'has(output.exit_code) && output.exit_code != 0'];
    case 'review_run': return ['output.outcome == "passed"', 'output.outcome == "failed"', 'output.blocking == 0'];
    case 'human_approval': return routeRejection ? ['output.approved == true', 'output.approved == false'] : ['output.approved == true'];
    case 'api_run': return ['output.status == 200', 'output.truncated == false'];
    default: return ['output.ok == true', 'output.status == "done"', 'output.result == true'];
  }
}

export function edgeConditionPill(source: WorkflowNode | undefined, c: string): string {
  const t = c.replace(/\s+/g, ' ').trim();
  if (needsEdgeReview(t)) return 'Review';
  if (source?.kind === 'human_approval') {
    if (/^output\.approved\s*==\s*true$/.test(t)) return 'Approved';
    if (/^output\.approved\s*==\s*false$/.test(t)) return 'Denied';
  }
  // Fan-out midpoints sit just 116 px apart (half a card plus half a gap).
  return branchSide(source?.kind, t) ?? (t.length > 13 ? `${t.slice(0, 12)}…` : t);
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
