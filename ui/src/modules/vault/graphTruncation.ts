import { formatNumber, getCollator, getNumberFormat } from '../../lib/intlCache.ts';
// The graph status line when the server left nodes or links out: a local
// graph keeps the nearest 300 notes / 1,500 links, the full graph keeps an
// edge budget. Say how much is shown instead of silently drawing a part.
import type { VaultGraphPayload } from '../../lib/api/types';

/** Cached locale formatters shared by Vault graph/note views (zero per-render Intl churn). */
export const VAULT_COLLATOR = getCollator();
export const VAULT_INT_FMT = getNumberFormat();

export interface TruncationNote {
  label: string;
  title: string;
}

type Counted = Pick<VaultGraphPayload, 'truncated' | 'total_nodes' | 'total_edges' | 'paths' | 'edges'>;

export const EMPTY_GRAPH_PAYLOAD: VaultGraphPayload = {
  paths: [], titles: [], types: [], type_labels: [], services: [], service_labels: [],
  tag_off: [0], tag_ids: [], tag_labels: [], flags: [], edges: [], truncated: false,
};

export function payloadSig(p: VaultGraphPayload): string {
  let h = 0x811c9dc5;
  const mix = (x: number): void => { h = Math.imul(h ^ x, 0x01000193); };
  const str = (t: string | null | undefined): void => {
    const u = t ?? '';
    for (let i = 0; i < u.length; i++) mix(u.charCodeAt(i));
    mix(0x1f);
  };
  for (const a of [p.flags, p.types, p.services, p.tag_off, p.tag_ids, p.edges]) {
    mix(a.length);
    for (let i = 0; i < a.length; i++) mix(a[i]);
  }
  for (const a of [p.paths, p.titles, p.type_labels, p.service_labels, p.tag_labels]) {
    mix(a.length);
    for (const t of a) str(t);
  }
  mix(p.truncated ? 1 : 0);
  return `${p.paths.length}:${p.edges.length}:${h >>> 0}`;
}

export function buildGroupColors(groupLabels: readonly string[], dark: boolean): string[] {
  return groupLabels.map((_, gi) => {
    const hue = (gi * 137.508) % 360;
    return dark ? `hsl(${hue.toFixed(1)}, 62%, 62%)` : `hsl(${hue.toFixed(1)}, 60%, 42%)`;
  });
}

export function buildCsrAdjacency(
  nodeCount: number,
  edgeCount: number,
  edges: Uint32Array,
): { deg: Uint32Array; adjOff: Int32Array; adjList: Int32Array; clean: boolean } {
  const deg = new Uint32Array(nodeCount);
  let clean = true;
  for (let e = 0; e < edgeCount; e++) {
    const a = edges[e * 2], b = edges[e * 2 + 1];
    if (a === b) clean = false;
    deg[a]++;
    deg[b]++;
  }
  const adjOff = new Int32Array(nodeCount + 1);
  for (let i = 0; i < nodeCount; i++) adjOff[i + 1] = adjOff[i] + deg[i];
  const adjList = new Int32Array(edgeCount * 2);
  const cur = Int32Array.from(adjOff.subarray(0, nodeCount));
  for (let e = 0; e < edgeCount; e++) {
    const a = edges[e * 2], b = edges[e * 2 + 1];
    adjList[cur[a]++] = b;
    adjList[cur[b]++] = a;
  }
  return { deg, adjOff, adjList, clean };
}

export function truncationNote(p: Counted): TruncationNote | null {
  if (!p.truncated) return null;
  const n = (x: number) => formatNumber(x);
  if (p.total_nodes != null) {
    return {
      label: `Showing ${n(p.paths.length)} of ${n(p.total_nodes)}+ notes`,
      title: 'This neighbourhood is too large to draw legibly. The nearest notes are shown; open a note further out to explore from there.',
    };
  }
  if (p.total_edges != null) {
    return {
      label: `Showing ${n(p.edges.length / 2)} of ${n(p.total_edges)} links`,
      title: 'Link budget reached. The best-connected links are shown.',
    };
  }
  return { label: 'Truncated', title: 'Some links were left out by the server.' };
}
