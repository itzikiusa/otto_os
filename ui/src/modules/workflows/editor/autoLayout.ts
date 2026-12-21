// The editor's layout (pure): every graph is drawn top to bottom, computed on
// each render — stored node x/y stay in the data untouched (old builds and
// imports keep them) but are no longer used to draw (ux.md §9.1, DR-026).
//
// Longest-path layering from the trigger, then one barycentre pass inside each
// layer; ties keep the stored order — (y, x), then graph index — because
// legacy graphs were drawn left to right, so y carries their branch order.
// A card sits under the middle of its parents (a lone child under its parent,
// a join under the span it joins, a fan centred under its source), pushed
// apart only as far as the cards need.
// A step no trigger reaches (its incoming edge was deleted, or a cycle) goes
// to a bottom "Not connected" row instead of jumping beside the trigger.
import type { WorkflowGraph, WorkflowNode } from '../../../lib/api/types';

export const CARD_W = 208;
export const CARD_H = 64;
/** Top of one layer to the top of the next. */
export const LAYER_PITCH = 100;
const COL_GAP = 24;
/** Extra room above the "Not connected" row for its label. */
const LOOSE_GAP = 40;

export interface Layout {
  pos: Record<string, { x: number; y: number }>;
  /** Node ids per layer, in drawing order (the phone outline reads this). */
  layers: string[][];
  /** Steps no trigger reaches, in stored order. */
  loose: string[];
  /** Top of the "Not connected" row (null when every step is connected). */
  looseY: number | null;
  width: number;
  height: number;
}

const byStored = (a: { n: WorkflowNode; i: number }, b: { n: WorkflowNode; i: number }): number =>
  a.n.y - b.n.y || a.n.x - b.n.x || a.i - b.i;

export function autoLayout(graph: WorkflowGraph, isTrigger: (kind: string) => boolean = (k) => k === 'manual_trigger'): Layout {
  const items = graph.nodes.map((n, i) => ({ n, i }));
  const ids = new Set<string>();
  for (const x of items) ids.add(x.n.id);
  const out = new Map<string, string[]>();
  const parents = new Map<string, string[]>();
  const edges: typeof graph.edges = [];
  for (const e of graph.edges) {
    if (!ids.has(e.source) || !ids.has(e.target) || e.source === e.target) continue;
    edges.push(e);
    let outs = out.get(e.source);
    if (!outs) { outs = []; out.set(e.source, outs); }
    outs.push(e.target);
    let ps = parents.get(e.target);
    if (!ps) { ps = []; parents.set(e.target, ps); }
    ps.push(e.source);
  }
  // Roots: the triggers; a graph without one starts from its sources.
  let roots = items.filter((x) => isTrigger(x.n.kind));
  if (roots.length === 0) roots = items.filter((x) => !parents.has(x.n.id));
  // What the roots reach.
  const reached = new Set<string>();
  const queue: string[] = [];
  for (const r of roots) {
    if (!reached.has(r.n.id)) {
      reached.add(r.n.id);
      queue.push(r.n.id);
    }
  }
  for (let qi = 0; qi < queue.length; qi++) {
    const outs = out.get(queue[qi]);
    if (!outs) continue;
    for (const t of outs) {
      if (!reached.has(t)) {
        reached.add(t);
        queue.push(t);
      }
    }
  }
  // Longest path (Kahn over the reached part; a cycle never drains and is loose).
  const indeg = new Map<string, number>();
  for (const e of edges) {
    if (reached.has(e.source) && reached.has(e.target)) {
      indeg.set(e.target, (indeg.get(e.target) ?? 0) + 1);
    }
  }
  const layer = new Map<string, number>();
  const ready: string[] = [];
  for (const x of items) {
    if (reached.has(x.n.id) && !indeg.get(x.n.id)) {
      layer.set(x.n.id, 0);
      ready.push(x.n.id);
    }
  }
  for (let ri = 0; ri < ready.length; ri++) {
    const id = ready[ri];
    const nextLayer = layer.get(id)! + 1;
    const outs = out.get(id);
    if (!outs) continue;
    for (const t of outs) {
      if (!reached.has(t)) continue;
      const cur = layer.get(t);
      if (cur === undefined || nextLayer > cur) layer.set(t, nextLayer);
      const left = indeg.get(t)! - 1;
      indeg.set(t, left);
      if (left === 0) ready.push(t);
    }
  }
  // Bucket placed nodes by layer in a single pass.
  let depth = 0;
  for (const x of items) {
    const lv = layer.get(x.n.id);
    if (lv !== undefined && !indeg.get(x.n.id) && lv + 1 > depth) depth = lv + 1;
  }
  const buckets: { n: WorkflowNode; i: number }[][] = Array.from({ length: depth }, () => []);
  for (const x of items) {
    const lv = layer.get(x.n.id);
    if (lv !== undefined && !indeg.get(x.n.id)) buckets[lv].push(x);
  }
  const layers: string[][] = [];
  const slot = new Map<string, number>();
  for (let k = 0; k < depth; k++) {
    const here = buckets[k];
    if (here.length > 1) {
      const keyed = here.map((x) => {
        const ps = parents.get(x.n.id);
        let sum = 0;
        let count = 0;
        if (ps) {
          for (const p of ps) {
            const s = slot.get(p);
            if (s !== undefined) { sum += s; count++; }
          }
        }
        return { n: x.n, i: x.i, b: count ? sum / count : 0 };
      });
      keyed.sort((a, b) => a.b - b.b || byStored(a, b));
      const idsInLayer = new Array<string>(keyed.length);
      for (let i = 0; i < keyed.length; i++) {
        const id = keyed[i].n.id;
        slot.set(id, i);
        idsInLayer[i] = id;
      }
      layers.push(idsInLayer);
    } else if (here.length === 1) {
      const id = here[0].n.id;
      slot.set(id, 0);
      layers.push([id]);
    } else {
      layers.push([]);
    }
  }
  const loose = items.filter((x) => !slot.has(x.n.id)).sort(byStored).map((x) => x.n.id);
  const PITCH = CARD_W + COL_GAP;
  const pos: Layout['pos'] = {};
  let minX = Infinity;
  let maxX = -Infinity;
  for (let k = 0; k < layers.length; k++) {
    const l = layers[k];
    if (!l.length) continue;
    const len = l.length;
    // Where each card wants to be: the middle of its parents' span.
    const want = new Array<number>(len);
    const x = new Array<number>(len);
    let pushSum = 0;
    for (let i = 0; i < len; i++) {
      const ps = parents.get(l[i]);
      let pMin = Infinity;
      let pMax = -Infinity;
      if (ps) {
        for (const p of ps) {
          const pp = pos[p];
          if (pp) {
            if (pp.x < pMin) pMin = pp.x;
            if (pp.x > pMax) pMax = pp.x;
          }
        }
      }
      const w = pMin <= pMax ? (pMin + pMax) / 2 : i * PITCH;
      want[i] = w;
      const xi = i ? Math.max(w, x[i - 1] + PITCH) : w;
      x[i] = xi;
      pushSum += xi - w;
    }
    // In order, at least a pitch apart; then the layer moves back by its mean push.
    const push = pushSum / len;
    const y = k * LAYER_PITCH;
    for (let i = 0; i < len; i++) {
      const px = x[i] - push;
      pos[l[i]] = { x: px, y };
      if (px < minX) minX = px;
      if (px > maxX) maxX = px;
    }
  }
  const hasPlaced = minX <= maxX;
  const shiftX = hasPlaced ? minX : 0;
  if (hasPlaced) {
    for (const key in pos) pos[key].x -= shiftX;
  }
  const placedW = hasPlaced ? maxX - shiftX + CARD_W : 0;
  const looseW = loose.length * PITCH - COL_GAP;
  const width = Math.max(CARD_W, placedW, looseW);
  const bottom = layers.length ? (layers.length - 1) * LAYER_PITCH + CARD_H : 0;
  const looseY = loose.length ? bottom + LOOSE_GAP : null;
  for (let i = 0; i < loose.length; i++) {
    pos[loose[i]] = { x: (width - looseW) / 2 + i * PITCH, y: looseY! };
  }
  const height = looseY !== null ? looseY + CARD_H : bottom;
  return { pos, layers, loose, looseY, width, height };
}

/** The zoom an editor opens at: the whole graph when it fits (never above
 *  100 %); a graph that would shrink below 55 % opens at 80 % instead, its
 *  trigger at the top, and scrolls. (55 %, not 60 %: the 64 px cards with a
 *  run-state row keep a dozen steps whole on a laptop screen.) */
export function openZoom(layout: Pick<Layout, 'width' | 'height'>, viewW: number, viewH: number, pad = 32): number {
  const fit = Math.min(1, (viewW - 2 * pad) / Math.max(1, layout.width), (viewH - 2 * pad) / Math.max(1, layout.height));
  return fit < 0.55 ? 0.8 : fit;
}
