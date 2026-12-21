import type { ExcalidrawElementLike } from '../../lib/excalidraw/excalidraw-build';

function center(e: ExcalidrawElementLike): { x: number; y: number } {
  return {
    x: (Number(e.x) || 0) + (Number(e.width) || 0) / 2,
    y: (Number(e.y) || 0) + (Number(e.height) || 0) / 2,
  };
}

// Route arrows that the agent left as id-only (`start:{id}`/`end:{id}` with no
// geometry) — without this they (and their labels) collapse onto (0,0) when the
// scene goes through restoreElements (which doesn't auto-route). Give each such
// arrow explicit x/y + points between the two nodes' centres + bindings, and pull
// any bound text onto the arrow midpoint.
export function routeArrows(els: ExcalidrawElementLike[]): ExcalidrawElementLike[] {
  const byId = new Map<string, ExcalidrawElementLike>();
  for (const e of els) if (e && typeof e.id === 'string') byId.set(e.id, e);
  for (const a of els) {
    if (!a || a.type !== 'arrow') continue;
    const last = Array.isArray(a.points) ? a.points[a.points.length - 1] : null;
    const hasGeom = last && (Math.abs(last[0]) > 1 || Math.abs(last[1]) > 1);
    const sid = a.start?.id ?? a.startBinding?.elementId;
    const eid = a.end?.id ?? a.endBinding?.elementId;
    if (hasGeom || !sid || !eid) continue;
    const s = byId.get(sid);
    const t = byId.get(eid);
    if (!s || !t) continue;
    const sc = center(s);
    const tc = center(t);
    a.x = Math.round(sc.x);
    a.y = Math.round(sc.y);
    a.points = [
      [0, 0],
      [Math.round(tc.x - sc.x), Math.round(tc.y - sc.y)],
    ];
    a.width = Math.abs(tc.x - sc.x);
    a.height = Math.abs(tc.y - sc.y);
    a.startBinding = { elementId: sid, focus: 0, gap: 4 };
    a.endBinding = { elementId: eid, focus: 0, gap: 4 };
    delete a.start;
    delete a.end;
  }
  // RESCUE bound text (labels) that collapsed to ~(0,0): re-centre every bound
  // text on its container (arrow midpoint, or shape centre). Fixes legacy full
  // docs that an earlier converter scattered.
  for (const e of els) {
    if (!e || e.type !== 'text' || typeof e.containerId !== 'string') continue;
    const c = byId.get(e.containerId);
    if (!c) continue;
    const w = Number(e.width) || 0;
    const h = Number(e.height) || 0;
    if (c.type === 'arrow' && Array.isArray(c.points)) {
      const p = c.points[c.points.length - 1] ?? [0, 0];
      e.x = Math.round((Number(c.x) || 0) + p[0] / 2 - w / 2);
      e.y = Math.round((Number(c.y) || 0) + p[1] / 2 - h / 2);
    } else if (Number.isFinite(c.width) && Number.isFinite(c.height)) {
      e.x = Math.round((Number(c.x) || 0) + (Number(c.width) || 0) / 2 - w / 2);
      e.y = Math.round((Number(c.y) || 0) + (Number(c.height) || 0) / 2 - h / 2);
    }
  }
  return els;
}
