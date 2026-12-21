// 3D Studio & Generated Media QA engines (OT-34.16, OT-34.17, OT-34.18,
// OT-34.19, OT-34.20). Pure TypeScript — zero DOM/WebGL/network dependencies.

// ---------------------------------------------------------------------------
// OT-34.16 — Track generated media usage across multiple scenes
// ---------------------------------------------------------------------------

export interface GeneratedMediaAsset {
  assetId: string;
  title: string;
  kind: '3d' | 'tts' | 'image';
  headVersionSeq: number;
  availableVersions: number[];
}

export interface SceneMediaPlacement {
  sceneId: string;
  sceneTitle: string;
  assetId: string;
  referencedVersionSeq: number;
  instanceCount: number;
}

/** Link relations that represent an actual placement/embed in a scene (excludes provenance & plain references). */
export const SCENE_PLACEMENT_RELS: ReadonlySet<string> = new Set(['embeds', 'uses_component']);

export interface UsedInLinkLike {
  link: {
    src_artifact_id: string;
    rel: string;
    policy: string;
    pinned_version_id?: string | null;
  };
  other?: { id: string; title: string; format?: string } | null;
  label?: string;
}

/**
 * Build actual scene placements from incoming `usedIn` links for an asset,
 * excluding provenance (`derived_from`, `variant_of`, `resized_from`) and
 * non-placement references (`references`, `describes`, etc.).
 */
export function buildSceneMediaPlacements(
  artifact: { id: string; head_seq?: number | null; approved_version_id?: string | null },
  versionSeq: number,
  usedIn: readonly UsedInLinkLike[],
  seqOf: (versionId: string) => number | null,
): SceneMediaPlacement[] {
  const headSeq = artifact.head_seq ?? versionSeq;
  const grouped = new Map<string, SceneMediaPlacement>();
  for (const row of usedIn) {
    if (!SCENE_PLACEMENT_RELS.has(row.link.rel)) continue;
    const sceneId = row.other?.id ?? row.link.src_artifact_id;
    const sceneTitle = row.label || row.other?.title || sceneId;
    const refSeq =
      row.link.policy === 'pinned'
        ? (row.link.pinned_version_id ? (seqOf(row.link.pinned_version_id) ?? 1) : 1)
        : row.link.policy === 'follow_approved'
          ? (artifact.approved_version_id ? (seqOf(artifact.approved_version_id) ?? headSeq) : headSeq)
          : headSeq;
    const key = `${sceneId}:${refSeq}`;
    const existing = grouped.get(key);
    if (existing) {
      existing.instanceCount += 1;
    } else {
      grouped.set(key, {
        sceneId,
        sceneTitle,
        assetId: artifact.id,
        referencedVersionSeq: refSeq,
        instanceCount: 1,
      });
    }
  }
  return [...grouped.values()];
}

/** Per-artifact silhouette baseline store that survives QA panel unmounts and Studio3D version remounts. */
export class SilhouetteBaselineStore {
  private readonly baselines = new Map<string, Mesh3dSample>();

  pin(artifactId: string, sample: Mesh3dSample): Mesh3dSample {
    const copy: Mesh3dSample = {
      label: sample.label,
      versionSeq: sample.versionSeq,
      vertices: sample.vertices.map((v) => [v[0], v[1], v[2]] as Vec3),
      indices: sample.indices ? [...sample.indices] : undefined,
    };
    this.baselines.set(artifactId, copy);
    return copy;
  }

  get(artifactId: string): Mesh3dSample | null {
    return this.baselines.get(artifactId) ?? null;
  }

  clear(artifactId: string): void {
    this.baselines.delete(artifactId);
  }

  compare(artifactId: string, current: Mesh3dSample, gridRes = 32): SilhouetteComparisonReport | null {
    const base = this.baselines.get(artifactId);
    if (!base || current.vertices.length === 0) return null;
    return compare3dSilhouettes(base, current, gridRes);
  }
}

export interface AssetSceneUsage {
  assetId: string;
  title: string;
  kind: '3d' | 'tts' | 'image';
  headVersionSeq: number;
  totalInstances: number;
  sceneCount: number;
  staleSceneCount: number;
  scenes: SceneMediaPlacement[];
  unused: boolean;
}

export interface MediaUsageLedger {
  totalAssets: number;
  unusedAssetCount: number;
  totalStaleReferences: number;
  assets: AssetSceneUsage[];
}

export function trackGeneratedMediaUsage(
  assets: readonly GeneratedMediaAsset[],
  placements: readonly SceneMediaPlacement[],
): MediaUsageLedger {
  const byAsset = new Map<string, SceneMediaPlacement[]>();
  for (const p of placements) {
    const list = byAsset.get(p.assetId) ?? [];
    list.push({ ...p });
    byAsset.set(p.assetId, list);
  }

  const entries: AssetSceneUsage[] = [];
  let unusedAssetCount = 0;
  let totalStaleReferences = 0;

  for (const asset of assets) {
    const scenes = (byAsset.get(asset.assetId) ?? []).sort((a, b) => a.sceneId.localeCompare(b.sceneId));
    const distinct = new Set(scenes.map((s) => s.sceneId));
    const totalInstances = scenes.reduce((sum, s) => sum + s.instanceCount, 0);
    const staleSceneCount = scenes.filter((s) => s.referencedVersionSeq < asset.headVersionSeq).length;
    const unused = scenes.length === 0;
    if (unused) unusedAssetCount += 1;
    totalStaleReferences += staleSceneCount;

    entries.push({
      assetId: asset.assetId,
      title: asset.title,
      kind: asset.kind,
      headVersionSeq: asset.headVersionSeq,
      totalInstances,
      sceneCount: distinct.size,
      staleSceneCount,
      scenes,
      unused,
    });
  }

  return {
    totalAssets: entries.length,
    unusedAssetCount,
    totalStaleReferences,
    assets: entries,
  };
}

// ---------------------------------------------------------------------------
// OT-34.17 — Compare 3D silhouettes from matched front and side cameras
// ---------------------------------------------------------------------------

export type Vec3 = readonly [number, number, number];

export interface Mesh3dSample {
  label: string;
  versionSeq: number;
  vertices: readonly Vec3[];
  /** Optional triangle indices (3 per triangle). When supplied, exact mesh
   *  triangle surfaces are rasterized; otherwise the 2D projected convex hull
   *  is filled solidly so tessellation/subdivision never changes the score. */
  indices?: readonly number[];
}

export interface OrthoCameraPose {
  view: 'front' | 'side';
  position: [number, number, number];
  target: [number, number, number];
  up: [number, number, number];
  orthoHalfExtent: number;
}

export interface SilhouetteViewComparison {
  view: 'front' | 'side';
  camera: OrthoCameraPose;
  iou: number;
  areaDeltaPct: number;
  leftOccupiedCells: number;
  rightOccupiedCells: number;
  widthDeltaM: number;
  heightDeltaM: number;
}

export interface SilhouetteComparisonReport {
  leftLabel: string;
  rightLabel: string;
  leftVersionSeq: number;
  rightVersionSeq: number;
  front: SilhouetteViewComparison;
  side: SilhouetteViewComparison;
  camerasMatched: boolean;
}

export function compare3dSilhouettes(
  left: Mesh3dSample,
  right: Mesh3dSample,
  gridRes = 32,
): SilhouetteComparisonReport {
  const res = Math.min(128, Math.max(8, Math.floor(gridRes)));
  const { minB, maxB } = unionBounds(left.vertices, right.vertices);
  const center: [number, number, number] = [
    (minB[0] + maxB[0]) * 0.5,
    (minB[1] + maxB[1]) * 0.5,
    (minB[2] + maxB[2]) * 0.5,
  ];
  const maxSpan = Math.max(0.01, maxB[0] - minB[0], maxB[1] - minB[1], maxB[2] - minB[2]);
  const halfExtent = round4(maxSpan * 0.6);
  const dist = round4(maxSpan * 2.5);

  const frontCam: OrthoCameraPose = {
    view: 'front',
    position: [round4(center[0]), round4(center[1]), round4(center[2] + dist)],
    target: [round4(center[0]), round4(center[1]), round4(center[2])],
    up: [0, 1, 0],
    orthoHalfExtent: halfExtent,
  };
  const sideCam: OrthoCameraPose = {
    view: 'side',
    position: [round4(center[0] + dist), round4(center[1]), round4(center[2])],
    target: [round4(center[0]), round4(center[1]), round4(center[2])],
    up: [0, 1, 0],
    orthoHalfExtent: halfExtent,
  };

  return {
    leftLabel: left.label,
    rightLabel: right.label,
    leftVersionSeq: left.versionSeq,
    rightVersionSeq: right.versionSeq,
    front: compareView('front', frontCam, left.vertices, left.indices, right.vertices, right.indices, center, halfExtent, res, 0, 1),
    side: compareView('side', sideCam, left.vertices, left.indices, right.vertices, right.indices, center, halfExtent, res, 2, 1),
    camerasMatched: true,
  };
}

function compareView(
  view: 'front' | 'side',
  camera: OrthoCameraPose,
  leftVerts: readonly Vec3[],
  leftIndices: readonly number[] | undefined,
  rightVerts: readonly Vec3[],
  rightIndices: readonly number[] | undefined,
  center: readonly [number, number, number],
  halfExtent: number,
  res: number,
  axisU: 0 | 1 | 2,
  axisV: 0 | 1 | 2,
): SilhouetteViewComparison {
  const leftMask = rasterizeSilhouette(leftVerts, leftIndices, center, halfExtent, res, axisU, axisV);
  const rightMask = rasterizeSilhouette(rightVerts, rightIndices, center, halfExtent, res, axisU, axisV);

  let inter = 0;
  let union = 0;
  let leftOcc = 0;
  let rightOcc = 0;
  for (let i = 0; i < leftMask.length; i++) {
    const l = leftMask[i];
    const r = rightMask[i];
    if (l) leftOcc += 1;
    if (r) rightOcc += 1;
    if (l && r) inter += 1;
    if (l || r) union += 1;
  }
  const iou = union > 0 ? round4(inter / union) : 1;
  const areaDeltaPct = leftOcc > 0 ? round2(((rightOcc - leftOcc) / leftOcc) * 100) : rightOcc > 0 ? 100 : 0;
  const [lw, lh] = projectedExtents(leftVerts, axisU, axisV);
  const [rw, rh] = projectedExtents(rightVerts, axisU, axisV);

  return {
    view,
    camera,
    iou,
    areaDeltaPct,
    leftOccupiedCells: leftOcc,
    rightOccupiedCells: rightOcc,
    widthDeltaM: round4(rw - lw),
    heightDeltaM: round4(rh - lh),
  };
}

function unionBounds(a: readonly Vec3[], b: readonly Vec3[]): { minB: [number, number, number]; maxB: [number, number, number] } {
  const minB: [number, number, number] = [Infinity, Infinity, Infinity];
  const maxB: [number, number, number] = [-Infinity, -Infinity, -Infinity];
  for (const p of [...a, ...b]) {
    for (let i = 0; i < 3; i++) {
      if (p[i] < minB[i]) minB[i] = p[i];
      if (p[i] > maxB[i]) maxB[i] = p[i];
    }
  }
  if (!Number.isFinite(minB[0])) {
    return { minB: [-0.5, -0.5, -0.5], maxB: [0.5, 0.5, 0.5] };
  }
  return { minB, maxB };
}

function projectedExtents(verts: readonly Vec3[], axisU: 0 | 1 | 2, axisV: 0 | 1 | 2): [number, number] {
  if (verts.length === 0) return [0, 0];
  let minU = Infinity;
  let maxU = -Infinity;
  let minV = Infinity;
  let maxV = -Infinity;
  for (const p of verts) {
    if (p[axisU] < minU) minU = p[axisU];
    if (p[axisU] > maxU) maxU = p[axisU];
    if (p[axisV] < minV) minV = p[axisV];
    if (p[axisV] > maxV) maxV = p[axisV];
  }
  return [Math.max(0, maxU - minU), Math.max(0, maxV - minV)];
}

type Vec2 = readonly [number, number];

function cross2(o: Vec2, a: Vec2, b: Vec2): number {
  return (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
}

function convexHull2d(pts: readonly Vec2[]): Vec2[] {
  if (pts.length <= 2) return [...pts];
  const sorted = [...pts].sort((a, b) => (a[0] !== b[0] ? a[0] - b[0] : a[1] - b[1]));
  const dedup: Vec2[] = [];
  for (const p of sorted) {
    const prev = dedup[dedup.length - 1];
    if (!prev || Math.abs(p[0] - prev[0]) > 1e-9 || Math.abs(p[1] - prev[1]) > 1e-9) {
      dedup.push(p);
    }
  }
  if (dedup.length <= 2) return dedup;
  const lower: Vec2[] = [];
  for (const p of dedup) {
    while (lower.length >= 2 && cross2(lower[lower.length - 2], lower[lower.length - 1], p) <= 1e-9) {
      lower.pop();
    }
    lower.push(p);
  }
  const upper: Vec2[] = [];
  for (let i = dedup.length - 1; i >= 0; i--) {
    const p = dedup[i];
    while (upper.length >= 2 && cross2(upper[upper.length - 2], upper[upper.length - 1], p) <= 1e-9) {
      upper.pop();
    }
    upper.push(p);
  }
  lower.pop();
  upper.pop();
  return [...lower, ...upper];
}

function rasterizeTriangle2d(grid: boolean[], res: number, a: Vec2, b: Vec2, c: Vec2): void {
  const minX = Math.max(0, Math.floor(Math.min(a[0], b[0], c[0])));
  const maxX = Math.min(res - 1, Math.ceil(Math.max(a[0], b[0], c[0])));
  const minY = Math.max(0, Math.floor(Math.min(a[1], b[1], c[1])));
  const maxY = Math.min(res - 1, Math.ceil(Math.max(a[1], b[1], c[1])));
  const area = cross2(a, b, c);
  if (Math.abs(area) < 1e-9) return;
  const sign = area > 0 ? 1 : -1;
  for (let gy = minY; gy <= maxY; gy++) {
    const py = gy + 0.5;
    for (let gx = minX; gx <= maxX; gx++) {
      const p: Vec2 = [gx + 0.5, py];
      if (cross2(b, c, p) * sign >= -1e-6 && cross2(c, a, p) * sign >= -1e-6 && cross2(a, b, p) * sign >= -1e-6) {
        grid[gy * res + gx] = true;
      }
    }
  }
}

function rasterizeSilhouette(
  verts: readonly Vec3[],
  indices: readonly number[] | undefined,
  center: readonly [number, number, number],
  halfExtent: number,
  res: number,
  axisU: 0 | 1 | 2,
  axisV: 0 | 1 | 2,
): boolean[] {
  const grid = new Array<boolean>(res * res).fill(false);
  if (verts.length === 0 || halfExtent <= 0) return grid;
  const inv = 1 / (2 * halfExtent);
  const projected: Vec2[] = verts.map((p) => [
    Math.min(1, Math.max(0, (p[axisU] - (center[axisU] - halfExtent)) * inv)) * res,
    Math.min(1, Math.max(0, (p[axisV] - (center[axisV] - halfExtent)) * inv)) * res,
  ]);

  if (indices && indices.length >= 3) {
    for (let i = 0; i + 2 < indices.length; i += 3) {
      const a = projected[indices[i]];
      const b = projected[indices[i + 1]];
      const c = projected[indices[i + 2]];
      if (a && b && c) rasterizeTriangle2d(grid, res, a, b, c);
    }
  } else {
    const hull = convexHull2d(projected);
    if (hull.length >= 3) {
      for (let i = 1; i < hull.length - 1; i++) {
        rasterizeTriangle2d(grid, res, hull[0], hull[i], hull[i + 1]);
      }
    } else {
      for (const p of projected) {
        const gx = Math.min(res - 1, Math.max(0, Math.floor(p[0])));
        const gy = Math.min(res - 1, Math.max(0, Math.floor(p[1])));
        grid[gy * res + gx] = true;
      }
    }
  }
  return grid;
}

// ---------------------------------------------------------------------------
// OT-34.18 — Report mesh budget and texture memory by asset
// ---------------------------------------------------------------------------

export interface TextureAssetSpec {
  name: string;
  width: number;
  height: number;
  format: 'rgba8' | 'rgb8' | 'rgba16f' | 'bc7' | 'astc4x4' | 'ktx2' | string;
  mipmaps: boolean;
}

export interface MeshAssetSpec {
  assetId: string;
  name: string;
  versionSeq: number;
  triangles: number;
  vertices: number;
  drawCalls: number;
  textures: readonly TextureAssetSpec[];
}

export interface MeshBudgetLimits {
  maxTriangles: number;
  maxDrawCalls: number;
  maxTextureMemoryMb: number;
}

export interface AssetBudgetEntry {
  assetId: string;
  name: string;
  versionSeq: number;
  triangles: number;
  vertices: number;
  drawCalls: number;
  textureCount: number;
  textureMemoryBytes: number;
  textureMemoryMb: number;
  triangleBudgetPct: number;
  textureBudgetPct: number;
  overBudget: boolean;
  violations: string[];
}

export interface MeshBudgetReport {
  totalTriangles: number;
  totalDrawCalls: number;
  totalTextureMemoryBytes: number;
  totalTextureMemoryMb: number;
  overBudgetAssetCount: number;
  assets: AssetBudgetEntry[];
}

export function textureMemoryBytes(tex: TextureAssetSpec): number {
  const pixels = Math.max(0, tex.width) * Math.max(0, tex.height);
  const fmt = tex.format.toLowerCase();
  const base =
    fmt === 'rgba16f'
      ? pixels * 8
      : fmt === 'rgb8'
        ? pixels * 3
        : fmt === 'bc7' || fmt === 'astc4x4' || fmt === 'ktx2'
          ? pixels
          : pixels * 4;
  return tex.mipmaps ? Math.floor((base * 4) / 3) : base;
}

export function reportMeshAndTextureBudget(
  assets: readonly MeshAssetSpec[],
  limits: MeshBudgetLimits,
): MeshBudgetReport {
  const entries: AssetBudgetEntry[] = [];
  let totalTriangles = 0;
  let totalDrawCalls = 0;
  let totalTexBytes = 0;
  let overBudgetAssetCount = 0;

  for (const asset of assets) {
    const texBytes = asset.textures.reduce((acc, t) => acc + textureMemoryBytes(t), 0);
    const texMb = round2(texBytes / (1024 * 1024));
    const triPct = limits.maxTriangles > 0 ? round1((asset.triangles / limits.maxTriangles) * 100) : 0;
    const texPct = limits.maxTextureMemoryMb > 0 ? round1((texMb / limits.maxTextureMemoryMb) * 100) : 0;
    const violations: string[] = [];
    if (asset.triangles > limits.maxTriangles) {
      violations.push(`triangles ${asset.triangles} exceed limit ${limits.maxTriangles}`);
    }
    if (asset.drawCalls > limits.maxDrawCalls) {
      violations.push(`draw calls ${asset.drawCalls} exceed limit ${limits.maxDrawCalls}`);
    }
    if (texMb > limits.maxTextureMemoryMb) {
      violations.push(`texture memory ${texMb.toFixed(2)} MB exceeds limit ${limits.maxTextureMemoryMb.toFixed(2)} MB`);
    }
    const overBudget = violations.length > 0;
    if (overBudget) overBudgetAssetCount += 1;

    totalTriangles += asset.triangles;
    totalDrawCalls += asset.drawCalls;
    totalTexBytes += texBytes;

    entries.push({
      assetId: asset.assetId,
      name: asset.name,
      versionSeq: asset.versionSeq,
      triangles: asset.triangles,
      vertices: asset.vertices,
      drawCalls: asset.drawCalls,
      textureCount: asset.textures.length,
      textureMemoryBytes: texBytes,
      textureMemoryMb: texMb,
      triangleBudgetPct: triPct,
      textureBudgetPct: texPct,
      overBudget,
      violations,
    });
  }

  return {
    totalTriangles,
    totalDrawCalls,
    totalTextureMemoryBytes: totalTexBytes,
    totalTextureMemoryMb: round2(totalTexBytes / (1024 * 1024)),
    overBudgetAssetCount,
    assets: entries,
  };
}

// ---------------------------------------------------------------------------
// OT-34.19 — Show scale and orientation changes before model export
// ---------------------------------------------------------------------------

export interface ModelTransformSpec {
  unit: 'meters' | 'centimeters' | 'millimeters';
  upAxis: 'Y' | 'Z';
  forwardAxis: '-Z' | '+Z' | '+Y';
  handedness: 'right' | 'left';
  scale: [number, number, number];
  boundsExtents: [number, number, number];
}

export interface ExportTargetPreset {
  id: 'gltf' | 'unity' | 'unreal' | 'blender';
  label: string;
  spec: ModelTransformSpec;
}

export const MODEL_EXPORT_PRESETS: readonly ExportTargetPreset[] = [
  {
    id: 'gltf',
    label: 'glTF 2.0 (Y-up, meters, right-handed)',
    spec: { unit: 'meters', upAxis: 'Y', forwardAxis: '-Z', handedness: 'right', scale: [1, 1, 1], boundsExtents: [1, 1, 1] },
  },
  {
    id: 'unity',
    label: 'Unity (Y-up, meters, left-handed)',
    spec: { unit: 'meters', upAxis: 'Y', forwardAxis: '+Z', handedness: 'left', scale: [1, 1, 1], boundsExtents: [1, 1, 1] },
  },
  {
    id: 'unreal',
    label: 'Unreal Engine (Z-up, cm, left-handed)',
    spec: { unit: 'centimeters', upAxis: 'Z', forwardAxis: '+Y', handedness: 'left', scale: [1, 1, 1], boundsExtents: [1, 1, 1] },
  },
  {
    id: 'blender',
    label: 'Blender (Z-up, meters, right-handed)',
    spec: { unit: 'meters', upAxis: 'Z', forwardAxis: '-Z', handedness: 'right', scale: [1, 1, 1], boundsExtents: [1, 1, 1] },
  },
];

export interface ExportTransformPreview {
  versionSeq: number;
  targetPreset: string;
  /** Whether the export operation actually transforms geometry (`convert`) or
   *  writes the source asset bytes unchanged (`byte_copy`). */
  exportMode: 'convert' | 'byte_copy';
  /** True when exported file bytes are identical to the source artifact. */
  exportedBytesUnchanged: boolean;
  unitScaleMultiplier: number;
  effectiveScale: [number, number, number];
  rotationDeltaDeg: [number, number, number];
  handednessFlipped: boolean;
  resultingExtents: [number, number, number];
  targetUnit: string;
  /** Hypothetical conversion needed by the target engine at import time when
   *  `exportMode === 'byte_copy'`. */
  hypotheticalEngineConversion: {
    unitScaleMultiplier: number;
    rotationDeltaDeg: [number, number, number];
    handednessFlipped: boolean;
    resultingExtents: [number, number, number];
    targetUnit: string;
  };
  hasChanges: boolean;
  warnings: string[];
}

function metersPerUnit(unit: ModelTransformSpec['unit']): number {
  if (unit === 'centimeters') return 0.01;
  if (unit === 'millimeters') return 0.001;
  return 1;
}

export function previewModelExportTransforms(
  versionSeq: number,
  source: ModelTransformSpec,
  targetPreset: string,
  target: ModelTransformSpec,
  exportMode: 'convert' | 'byte_copy' = 'convert',
): ExportTransformPreview {
  const hypUnitMult = round4(metersPerUnit(source.unit) / metersPerUnit(target.unit));
  const hypRotX =
    source.upAxis === 'Z' && target.upAxis === 'Y'
      ? -90
      : source.upAxis === 'Y' && target.upAxis === 'Z'
        ? 90
        : 0;
  const hypRotY = source.forwardAxis !== target.forwardAxis && hypRotX === 0 ? 180 : 0;
  const hypRot: [number, number, number] = [hypRotX, hypRotY, 0];
  const hypHandednessFlipped = source.handedness !== target.handedness;
  const hypExtents: [number, number, number] =
    Math.abs(hypRotX) > 45
      ? [
          round4(source.boundsExtents[0] * hypUnitMult),
          round4(source.boundsExtents[2] * hypUnitMult),
          round4(source.boundsExtents[1] * hypUnitMult),
        ]
      : [
          round4(source.boundsExtents[0] * hypUnitMult),
          round4(source.boundsExtents[1] * hypUnitMult),
          round4(source.boundsExtents[2] * hypUnitMult),
        ];

  const isByteCopy = exportMode === 'byte_copy';
  const unitMult = isByteCopy ? 1 : hypUnitMult;
  const effectiveScale: [number, number, number] = isByteCopy
    ? [round4(source.scale[0]), round4(source.scale[1]), round4(source.scale[2])]
    : [
        round4(source.scale[0] * hypUnitMult),
        round4(source.scale[1] * hypUnitMult),
        round4(source.scale[2] * hypUnitMult),
      ];
  const rotationDeltaDeg: [number, number, number] = isByteCopy ? [0, 0, 0] : hypRot;
  const handednessFlipped = isByteCopy ? false : hypHandednessFlipped;
  const resultingExtents: [number, number, number] = isByteCopy
    ? [round4(source.boundsExtents[0]), round4(source.boundsExtents[1]), round4(source.boundsExtents[2])]
    : hypExtents;
  const targetUnit = isByteCopy ? source.unit : target.unit;

  const warnings: string[] = [];
  if (isByteCopy) {
    warnings.push(
      `Direct workspace export writes the original v${versionSeq} bytes unchanged (${source.unit}, ${source.upAxis}-up, ${source.handedness}-handed).`,
    );
    if (Math.abs(hypUnitMult - 1) > 1e-4 || hypRotX !== 0 || hypRotY !== 0 || hypHandednessFlipped) {
      warnings.push(
        `Target engine (${targetPreset}) import expectation differs (${hypUnitMult}x scale, [${hypRotX}, ${hypRotY}, 0]° rot${hypHandednessFlipped ? ', handedness flip' : ''}) — configure engine importer or convert before import.`,
      );
    }
  } else {
    if (Math.abs(hypUnitMult - 1) > 1e-4) {
      warnings.push(`Unit conversion (${source.unit} → ${target.unit}) scales coordinates by ${hypUnitMult}x.`);
    }
    if (hypRotX !== 0 || hypRotY !== 0) {
      warnings.push(
        `Axis conversion (${source.upAxis}-up/${source.forwardAxis} → ${target.upAxis}-up/${target.forwardAxis}) applies rotation [${hypRotX}, ${hypRotY}, 0]°.`,
      );
    }
    if (hypHandednessFlipped) {
      warnings.push(`Handedness flips (${source.handedness} → ${target.handedness}); winding order and normals change.`);
    }
  }
  if (
    Math.abs(source.scale[0] - source.scale[1]) > 1e-4 ||
    Math.abs(source.scale[1] - source.scale[2]) > 1e-4
  ) {
    warnings.push('Source model has non-uniform scale; apply scale before rigging.');
  }

  return {
    versionSeq,
    targetPreset,
    exportMode,
    exportedBytesUnchanged: isByteCopy,
    unitScaleMultiplier: unitMult,
    effectiveScale,
    rotationDeltaDeg,
    handednessFlipped,
    resultingExtents,
    targetUnit,
    hypotheticalEngineConversion: {
      unitScaleMultiplier: hypUnitMult,
      rotationDeltaDeg: hypRot,
      handednessFlipped: hypHandednessFlipped,
      resultingExtents: hypExtents,
      targetUnit: target.unit,
    },
    hasChanges: !isByteCopy && warnings.length > 0,
    warnings,
  };
}

// ---------------------------------------------------------------------------
// OT-34.20 — Detect animation foot sliding against the ground plane
// ---------------------------------------------------------------------------

export * from './mediaQaAnim.ts';

function round1(v: number): number {
  return Math.round(v * 10) / 10;
}
function round2(v: number): number {
  return Math.round(v * 100) / 100;
}
function round4(v: number): number {
  return Math.round(v * 10000) / 10000;
}
