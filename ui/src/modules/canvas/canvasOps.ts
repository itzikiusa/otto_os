import { safeJsonParseObject } from '../../lib/safeJson.ts';

// Canvas Studio pure workflow engines:
// - OT-34.23: Preview changes to a D2 diagram before replacing its source
// - OT-34.24: Preserve manual Canvas node positions during partial regeneration
// - OT-34.25: Link a selected Canvas region to a specific review discussion
// Pure TypeScript — zero DOM/network dependencies.

// ---------------------------------------------------------------------------
// OT-34.23 — Preview changes to a D2 diagram before replacing its source
// ---------------------------------------------------------------------------

export interface D2LineChange {
  lineNumber: number;
  kind: 'added' | 'removed' | 'modified';
  before: string | null;
  after: string | null;
}

export interface D2ChangePreview {
  currentVersionSeq: number;
  hasChanges: boolean;
  addedNodes: string[];
  removedNodes: string[];
  addedEdges: string[];
  removedEdges: string[];
  lineChanges: D2LineChange[];
  balancedBraces: boolean;
  warnings: string[];
}

export interface D2PreviewSession {
  currentVersionSeq: number;
  workingSource: string;
  proposedSource: string | null;
  versionHistory: Record<number, string>;
  stagePreview: (proposed: string) => D2ChangePreview;
  cancelPreview: () => string;
  applyPreview: () => number | null;
  version: (seq: number) => string | undefined;
}

export function createD2PreviewSession(initialVersionSeq: number, initialSource: string): D2PreviewSession {
  const session: D2PreviewSession = {
    currentVersionSeq: initialVersionSeq,
    workingSource: initialSource,
    proposedSource: null,
    versionHistory: { [initialVersionSeq]: initialSource },
    stagePreview(proposed) {
      session.proposedSource = proposed;
      return previewD2Changes(session.currentVersionSeq, session.workingSource, proposed);
    },
    cancelPreview() {
      session.proposedSource = null;
      return session.workingSource;
    },
    applyPreview() {
      if (session.proposedSource === null) return null;
      const next = session.proposedSource;
      session.proposedSource = null;
      const nextSeq = session.currentVersionSeq + 1;
      session.currentVersionSeq = nextSeq;
      session.workingSource = next;
      session.versionHistory[nextSeq] = next;
      return nextSeq;
    },
    version(seq) {
      return session.versionHistory[seq];
    },
  };
  return session;
}

export function previewD2Changes(
  currentVersionSeq: number,
  currentSource: string,
  proposedSource: string,
): D2ChangePreview {
  const cur = extractD2Symbols(currentSource);
  const next = extractD2Symbols(proposedSource);

  const addedNodes = [...next.nodes].filter((n) => !cur.nodes.has(n)).sort();
  const removedNodes = [...cur.nodes].filter((n) => !next.nodes.has(n)).sort();
  const addedEdges = [...next.edges].filter((e) => !cur.edges.has(e)).sort();
  const removedEdges = [...cur.edges].filter((e) => !next.edges.has(e)).sort();

  const curLines = currentSource.length ? currentSource.split('\n') : [];
  const nextLines = proposedSource.length ? proposedSource.split('\n') : [];
  const maxLines = Math.max(curLines.length, nextLines.length);
  const lineChanges: D2LineChange[] = [];

  for (let i = 0; i < maxLines; i++) {
    const a = i < curLines.length ? curLines[i] : null;
    const b = i < nextLines.length ? nextLines[i] : null;
    if (a !== null && b !== null && a !== b) {
      lineChanges.push({ lineNumber: i + 1, kind: 'modified', before: a, after: b });
    } else if (a === null && b !== null) {
      lineChanges.push({ lineNumber: i + 1, kind: 'added', before: null, after: b });
    } else if (a !== null && b === null) {
      lineChanges.push({ lineNumber: i + 1, kind: 'removed', before: a, after: null });
    }
  }

  const balancedBraces = bracesBalanced(proposedSource);
  const warnings: string[] = [];
  if (!balancedBraces) warnings.push('Proposed D2 source has unbalanced `{` / `}` braces.');
  if (!proposedSource.trim() && currentSource.trim()) {
    warnings.push('Proposed change clears the entire D2 diagram.');
  }

  return {
    currentVersionSeq,
    hasChanges: currentSource !== proposedSource,
    addedNodes,
    removedNodes,
    addedEdges,
    removedEdges,
    lineChanges,
    balancedBraces,
    warnings,
  };
}

function extractD2Symbols(src: string): { nodes: Set<string>; edges: Set<string> } {
  const nodes = new Set<string>();
  const edges = new Set<string>();
  const ops = ['<->', '->', '<-', '--'];
  for (const raw of src.split('\n')) {
    const line = raw.split('#')[0].trim();
    if (!line || line === '{' || line === '}') continue;
    const op = ops.find((o) => line.includes(o));
    if (op) {
      const sig = line.split(':')[0].trim();
      edges.add(sig);
      for (const part of sig.split(op)) {
        const id = part.trim().replace(/\{$/, '').trim();
        if (id) nodes.add(id);
      }
    } else if (line.includes(':')) {
      const id = line.split(':')[0].trim().replace(/\{$/, '').trim();
      if (id && !id.startsWith('style.')) nodes.add(id);
    } else {
      const id = line.replace(/\{$/, '').trim();
      if (id) nodes.add(id);
    }
  }
  return { nodes, edges };
}

function bracesBalanced(src: string): boolean {
  let depth = 0;
  for (const ch of src) {
    if (ch === '{') depth += 1;
    else if (ch === '}') {
      depth -= 1;
      if (depth < 0) return false;
    }
  }
  return depth === 0;
}

// ---------------------------------------------------------------------------
// OT-34.24 — Preserve manual Canvas node positions during partial regeneration
// ---------------------------------------------------------------------------

export interface CanvasNodeGeom {
  id: string;
  label: string;
  x: number;
  y: number;
  width: number;
  height: number;
  manuallyPositioned?: boolean;
}

export interface PartialRegenMergeResult {
  mergedNodes: CanvasNodeGeom[];
  preservedIds: string[];
  repositionedIds: string[];
  addedIds: string[];
  removedIds: string[];
}

export function preserveManualNodePositions(
  current: readonly CanvasNodeGeom[],
  regenerated: readonly CanvasNodeGeom[],
  pinnedIds: readonly string[] = [],
): PartialRegenMergeResult {
  const pinned = new Set(pinnedIds);
  const byId = new Map(current.map((n) => [n.id, n]));
  const byLabel = new Map(current.map((n) => [n.label, n]));

  const mergedNodes: CanvasNodeGeom[] = [];
  const preservedIds: string[] = [];
  const repositionedIds: string[] = [];
  const addedIds: string[] = [];
  const matchedCurrent = new Set<string>();

  for (const regen of regenerated) {
    const prev = byId.get(regen.id) ?? byLabel.get(regen.label);
    if (prev) {
      matchedCurrent.add(prev.id);
      const keep = Boolean(prev.manuallyPositioned) || pinned.has(prev.id) || pinned.has(regen.id);
      if (keep) {
        preservedIds.push(regen.id);
        mergedNodes.push({
          id: regen.id,
          label: regen.label,
          x: prev.x,
          y: prev.y,
          width: prev.width,
          height: prev.height,
          manuallyPositioned: true,
        });
      } else {
        repositionedIds.push(regen.id);
        mergedNodes.push({ ...regen, manuallyPositioned: false });
      }
    } else {
      addedIds.push(regen.id);
      mergedNodes.push({ ...regen, manuallyPositioned: false });
    }
  }

  const preservedBoxes = mergedNodes.filter((n) => n.manuallyPositioned);
  for (const node of mergedNodes) {
    if (node.manuallyPositioned) continue;
    let guard = 0;
    while (guard < 16 && overlapsAny(node, preservedBoxes)) {
      node.y += Math.max(60, node.height) + 24;
      guard += 1;
    }
  }

  const removedIds = current.filter((n) => !matchedCurrent.has(n.id)).map((n) => n.id);
  return { mergedNodes, preservedIds, repositionedIds, addedIds, removedIds };
}

function overlapsAny(node: CanvasNodeGeom, boxes: readonly CanvasNodeGeom[]): boolean {
  const pad = 12;
  return boxes.some(
    (b) =>
      node.x < b.x + b.width + pad &&
      node.x + node.width + pad > b.x &&
      node.y < b.y + b.height + pad &&
      node.y + node.height + pad > b.y,
  );
}

// ---------------------------------------------------------------------------
// OT-34.25 — Link a selected Canvas region to a specific review discussion
// ---------------------------------------------------------------------------

export interface CanvasRegionBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface CanvasRegionDiscussionLink {
  linkId: string;
  sceneId: string;
  versionSeq: number;
  versionId?: string | null;
  discussionId: string;
  discussionTitle: string;
  region: CanvasRegionBounds;
  nodeIds: string[];
  note: string;
  deepLinkUri: string;
}

export function formatRegionDeepLink(
  sceneId: string,
  versionSeq: number,
  region: CanvasRegionBounds,
  discussionId: string,
  versionId?: string | null,
): string {
  const base = `otto://canvas/${sceneId}@v${versionSeq}#region=${region.x.toFixed(1)},${region.y.toFixed(1)},${region.width.toFixed(1)},${region.height.toFixed(1)}&discussion=${discussionId}`;
  const cleanVid = versionId?.trim();
  return cleanVid ? `${base}&rev=${encodeURIComponent(cleanVid)}` : base;
}

export interface ParsedRegionDeepLink {
  sceneId: string;
  versionSeq: number;
  versionId: string | null;
  region: CanvasRegionBounds;
  discussionId: string;
}

/** Parse a versioned Canvas region deep link URI back into scene, version,
 *  optional stable saved revision ID (`&rev=...`), region bounding box, and
 *  discussion ID so reopening loads the exact saved revision before focusing. */
export function parseRegionDeepLink(uri: string): ParsedRegionDeepLink | null {
  const m =
    /^otto:\/\/canvas\/([^@#]+)(?:@v(\d+))?#region=(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?),(\d+(?:\.\d+)?),(\d+(?:\.\d+)?)&discussion=([^&]+)(?:&rev=([^&]+))?$/.exec(
      uri.trim(),
    );
  if (!m) return null;
  const x = Number(m[3]);
  const y = Number(m[4]);
  const width = Number(m[5]);
  const height = Number(m[6]);
  if (![x, y, width, height].every(Number.isFinite) || width <= 0 || height <= 0) return null;
  return {
    sceneId: m[1],
    versionSeq: m[2] ? Math.max(1, Number(m[2])) : 1,
    versionId: m[8] ? decodeURIComponent(m[8]) : null,
    region: { x, y, width, height },
    discussionId: m[7],
  };
}

/** Merge a regenerated Excalidraw JSON source against the previous board source,
 *  preserving manually positioned nodes (and shifting bound text labels +
 *  colliding newly generated nodes cleanly). */
export function mergeExcalidrawRegeneration(
  previousSource: string,
  regeneratedSource: string,
  pinnedIds: readonly string[],
): { source: string; merge: PartialRegenMergeResult } {
  const extract = (raw: string, manualSet: ReadonlySet<string>): CanvasNodeGeom[] => {
    try {
      const doc = safeJsonParseObject<{ elements?: Array<Record<string, unknown>> } | null>(raw, null);
      if (!Array.isArray(doc?.elements)) return [];
      const labels = new Map<string, string>();
      for (const el of doc.elements) {
        if (el.isDeleted === true) continue;
        if (typeof el.containerId === 'string' && typeof el.text === 'string' && el.text.trim()) {
          labels.set(el.containerId, el.text.trim());
        }
      }
      const out: CanvasNodeGeom[] = [];
      for (const el of doc.elements) {
        if (el.isDeleted === true) continue;
        const t = String(el.type ?? '');
        if (t === 'arrow' || t === 'line' || t === 'freedraw') continue;
        if (t === 'text' && typeof el.containerId === 'string') continue;
        if (typeof el.id !== 'string' || typeof el.x !== 'number' || typeof el.y !== 'number') continue;
        const cd = (el.customData && typeof el.customData === 'object' ? el.customData : null) as
          | Record<string, unknown>
          | null;
        out.push({
          id: el.id,
          label: labels.get(el.id) ?? (typeof el.text === 'string' && el.text.trim() ? el.text.trim() : el.id),
          x: el.x,
          y: el.y,
          width: typeof el.width === 'number' && el.width > 0 ? el.width : 120,
          height: typeof el.height === 'number' && el.height > 0 ? el.height : 60,
          manuallyPositioned: manualSet.has(el.id) || cd?.manuallyPositioned === true,
        });
      }
      return out;
    } catch {
      return [];
    }
  };

  const pinnedSet = new Set(pinnedIds);
  const current = extract(previousSource, pinnedSet);
  const regen = extract(regeneratedSource, new Set());
  const merge = preserveManualNodePositions(current, regen, pinnedIds);
  if (merge.preservedIds.length === 0) {
    return { source: regeneratedSource, merge };
  }

  try {
    const nextDoc = safeJsonParseObject<{ elements?: Array<Record<string, unknown>> } | null>(regeneratedSource, null);
    if (!Array.isArray(nextDoc?.elements)) return { source: regeneratedSource, merge };
    const byId = new Map(merge.mergedNodes.map((n) => [n.id, n]));
    const deltas = new Map<string, [number, number]>();
    for (const el of nextDoc.elements) {
      if (typeof el.id !== 'string') continue;
      const m = byId.get(el.id);
      if (!m) continue;
      const dx = m.x - (typeof el.x === 'number' ? el.x : m.x);
      const dy = m.y - (typeof el.y === 'number' ? el.y : m.y);
      if (Math.abs(dx) > 1e-6 || Math.abs(dy) > 1e-6) deltas.set(el.id, [dx, dy]);
      el.x = m.x;
      el.y = m.y;
      if (m.manuallyPositioned) {
        const prevCd = el.customData && typeof el.customData === 'object' ? (el.customData as Record<string, unknown>) : {};
        el.customData = { ...prevCd, manuallyPositioned: true };
      }
    }
    if (deltas.size > 0) {
      for (const el of nextDoc.elements) {
        if (typeof el.containerId === 'string') {
          const d = deltas.get(el.containerId);
          if (d && typeof el.x === 'number' && typeof el.y === 'number') {
            el.x += d[0];
            el.y += d[1];
          }
        }
      }
    }
    return { source: JSON.stringify(nextDoc), merge };
  } catch {
    return { source: regeneratedSource, merge };
  }
}

export interface ServerCanvasRegionLink {
  link_id: string;
  scene_id: string;
  version_seq: number;
  version_id?: string | null;
  discussion_id: string;
  discussion_title: string;
  region: CanvasRegionBounds;
  node_ids?: string[];
  note?: string;
  deep_link_uri: string;
}

export function fromServerRegionLink(raw: ServerCanvasRegionLink): CanvasRegionDiscussionLink {
  const seq = Math.max(1, Number(raw.version_seq) || 1);
  const parsed = raw.deep_link_uri ? parseRegionDeepLink(raw.deep_link_uri) : null;
  const versionId = raw.version_id ?? parsed?.versionId ?? null;
  return {
    linkId: raw.link_id,
    sceneId: raw.scene_id,
    versionSeq: seq,
    versionId,
    discussionId: raw.discussion_id,
    discussionTitle: raw.discussion_title || raw.discussion_id,
    region: {
      x: Number(raw.region?.x ?? 0),
      y: Number(raw.region?.y ?? 0),
      width: Math.max(1, Number(raw.region?.width ?? 1)),
      height: Math.max(1, Number(raw.region?.height ?? 1)),
    },
    nodeIds: Array.isArray(raw.node_ids) ? [...raw.node_ids] : [],
    note: raw.note ?? '',
    deepLinkUri:
      raw.deep_link_uri ||
      formatRegionDeepLink(raw.scene_id, seq, raw.region, raw.discussion_id, versionId),
  };
}

/**
 * Compute a strictly monotonic next revision sequence for new region links,
 * avoiding repeats when backend snapshots are throttled or capped at 30.
 */
export function nextMonotonicRegionVersionSeq(
  existingLinks: readonly Pick<CanvasRegionDiscussionLink, 'versionSeq'>[],
  savedVersionCount: number,
): number {
  const maxExisting = existingLinks.reduce((m, l) => Math.max(m, l.versionSeq || 0), 0);
  return Math.max(1, maxExisting + 1, savedVersionCount + 1);
}

export interface RegionLinkFocusHost {
  listVersions: (sceneId: string) => Promise<readonly { id: string }[]>;
  restoreVersion: (sceneId: string, versionId: string) => Promise<void>;
  focusRegion: (region: CanvasRegionBounds) => void;
  currentVersionId?: string | null;
  currentVersionSeq?: number;
}

export type RegionLinkFocusResult =
  | {
      status: 'focused';
      versionSeq: number;
      versionId: string | null;
      region: CanvasRegionBounds;
      restored: boolean;
    }
  | {
      status: 'unavailable';
      versionSeq: number;
      versionId: string | null;
      message: string;
    };

/**
 * Open the exact saved revision bound to a Canvas region link BEFORE focusing
 * the saved region bounds, or explicitly report it unavailable if that saved
 * revision is missing (never silently applying old v1 coordinates to a moved v2 board).
 */
export async function openAndFocusRegionLink(
  link: CanvasRegionDiscussionLink,
  host: RegionLinkFocusHost,
): Promise<RegionLinkFocusResult> {
  const parsed = parseRegionDeepLink(link.deepLinkUri);
  const targetRegion = parsed?.region ?? link.region;
  const targetSeq = parsed?.versionSeq ?? link.versionSeq;
  const targetVersionId = parsed?.versionId ?? link.versionId ?? null;

  if (targetVersionId) {
    const versions = await host.listVersions(link.sceneId);
    const exists = versions.some((v) => v.id === targetVersionId);
    if (!exists) {
      return {
        status: 'unavailable',
        versionSeq: targetSeq,
        versionId: targetVersionId,
        message: `Saved revision v${targetSeq} (${targetVersionId}) is no longer available in this scene’s history.`,
      };
    }
    let restored = false;
    if (host.currentVersionId !== targetVersionId) {
      await host.restoreVersion(link.sceneId, targetVersionId);
      restored = true;
    }
    host.focusRegion(targetRegion);
    return {
      status: 'focused',
      versionSeq: targetSeq,
      versionId: targetVersionId,
      region: targetRegion,
      restored,
    };
  }

  // Legacy link without a bound saved revision ID: only focus if still on the same revision.
  if (host.currentVersionSeq != null && host.currentVersionSeq > targetSeq) {
    return {
      status: 'unavailable',
      versionSeq: targetSeq,
      versionId: null,
      message: `Revision v${targetSeq} was not pinned to a saved snapshot and the board has moved on to v${host.currentVersionSeq}.`,
    };
  }
  host.focusRegion(targetRegion);
  return {
    status: 'focused',
    versionSeq: targetSeq,
    versionId: null,
    region: targetRegion,
    restored: false,
  };
}

export interface CreateRegionLinkDraft {
  versionSeq: number;
  discussionId: string;
  discussionTitle: string;
  region: CanvasRegionBounds;
  nodeIds: string[];
  note: string;
}

export function toCreateRegionLinkPayload(draft: CreateRegionLinkDraft): {
  version_seq: number;
  discussion_id: string;
  discussion_title: string;
  region: CanvasRegionBounds;
  node_ids: string[];
  note: string;
} {
  const discId = draft.discussionId.trim();
  if (!discId) throw new Error('Discussion ID cannot be empty.');
  const { region } = draft;
  if (!(Number.isFinite(region.width) && Number.isFinite(region.height) && region.width > 0 && region.height > 0)) {
    throw new Error('Selected Canvas region must have positive width and height.');
  }
  return {
    version_seq: Math.max(1, Math.floor(draft.versionSeq)),
    discussion_id: discId,
    discussion_title: (draft.discussionTitle || discId).trim(),
    region: {
      x: region.x,
      y: region.y,
      width: region.width,
      height: region.height,
    },
    node_ids: [...draft.nodeIds],
    note: draft.note.trim(),
  };
}

export function createRegionDiscussionLink(input: {
  linkId: string;
  sceneId: string;
  versionSeq: number;
  discussionId: string;
  discussionTitle: string;
  region: CanvasRegionBounds;
  nodeIds?: string[];
  note?: string;
}): CanvasRegionDiscussionLink {
  const discId = input.discussionId.trim();
  if (!discId) throw new Error('Discussion ID cannot be empty.');
  const { region } = input;
  if (!(Number.isFinite(region.width) && Number.isFinite(region.height) && region.width > 0 && region.height > 0)) {
    throw new Error('Selected Canvas region must have positive width and height.');
  }
  return {
    linkId: input.linkId,
    sceneId: input.sceneId,
    versionSeq: input.versionSeq,
    discussionId: discId,
    discussionTitle: input.discussionTitle.trim(),
    region: { ...region },
    nodeIds: [...(input.nodeIds ?? [])],
    note: (input.note ?? '').trim(),
    deepLinkUri: formatRegionDeepLink(input.sceneId, input.versionSeq, region, discId),
  };
}

export interface RegionLinkRegistry {
  committed: CanvasRegionDiscussionLink[];
  draft: CanvasRegionDiscussionLink | null;
  stageDraft: (link: CanvasRegionDiscussionLink) => void;
  cancelDraft: () => void;
  commitDraft: () => CanvasRegionDiscussionLink | null;
  linksForVersion: (versionSeq: number) => CanvasRegionDiscussionLink[];
}

export function createRegionLinkRegistry(initial: readonly CanvasRegionDiscussionLink[] = []): RegionLinkRegistry {
  const reg: RegionLinkRegistry = {
    committed: initial.map((l) => ({ ...l })),
    draft: null,
    stageDraft(link) {
      reg.draft = { ...link };
    },
    cancelDraft() {
      reg.draft = null;
    },
    commitDraft() {
      if (!reg.draft) return null;
      const item = reg.draft;
      reg.draft = null;
      reg.committed.push(item);
      return item;
    },
    linksForVersion(versionSeq) {
      return reg.committed.filter((l) => l.versionSeq === versionSeq);
    },
  };
  return reg;
}
