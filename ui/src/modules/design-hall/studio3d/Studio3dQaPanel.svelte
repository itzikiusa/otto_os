<script lang="ts">
  // 3D Studio live QA & Diagnostics panel (DetailPane → QA tab):
  // - OT-34.16: Cross-scene generated media usage & stale version tracking
  // - OT-34.17: Matched-camera front & side orthographic silhouette comparison
  // - OT-34.18: Per-asset mesh budget & GPU texture memory report
  // - OT-34.20: Animation foot-sliding detection against ground plane
  import { onMount } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import type { DesignArtifact } from '../../../lib/api/types';
  import type { MeshTopologyStats, RigInfo, SubMeshInfo } from '../../../lib/design/scene3d';
  import { loadThree } from '../../../lib/design/scene3d/build';
  import type { LinkRow } from '../model';
  import { openArtifact } from '../nav';
  import {
    buildSceneMediaPlacements,
    detectAnimationFootSliding,
    reportMeshAndTextureBudget,
    sampleWorldFootKeyframesFromRoot,
    trackGeneratedMediaUsage,
    type FootKeyframe,
    type Mesh3dSample,
    type MeshAssetSpec,
    type MeshBudgetLimits,
    type TextureAssetSpec,
    type ThreeLikeObject,
    type ThreePoseEvalApi,
    type Vec3,
  } from './mediaQa';
  import { qaBaselineStore } from './qaBaselineStore.svelte';

  interface Props {
    artifact: DesignArtifact;
    versionSeq: number;
    usedIn: readonly LinkRow[];
    seqOf: (versionId: string) => number | null;
    topologyStats: MeshTopologyStats;
    subMeshes: readonly SubMeshInfo[];
    rigInfo: RigInfo;
    activeClipIndex: number;
    /** Live Three.js Object3D root from Scene3DViewport.contentRoot(). */
    getContentRoot: () => unknown | null;
  }
  let {
    artifact,
    versionSeq,
    usedIn,
    seqOf,
    topologyStats,
    subMeshes,
    rigInfo,
    activeClipIndex,
    getContentRoot,
  }: Props = $props();

  let threeApi = $state<ThreePoseEvalApi | null>(null);
  onMount(() => {
    let alive = true;
    void loadThree()
      .then((t) => {
        if (alive) threeApi = t as unknown as ThreePoseEvalApi;
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  });

  // ── OT-34.16: Cross-scene media usage ─────────────────────────────────────
  const usageLedger = $derived.by(() => {
    const headSeq = artifact.head_seq ?? versionSeq;
    const placements = buildSceneMediaPlacements(artifact, versionSeq, usedIn, seqOf);
    return trackGeneratedMediaUsage(
      [
        {
          assetId: artifact.id,
          title: artifact.title,
          kind: '3d',
          headVersionSeq: headSeq,
          availableVersions: Array.from({ length: Math.max(1, headSeq) }, (_, i) => i + 1),
        },
      ],
      placements,
    );
  });
  const assetUsage = $derived(usageLedger.assets[0] ?? null);

  // ── Extract real mesh geometry, textures & foot tracks from Three.js root ──
  interface ThreeLikeNode extends ThreeLikeObject {
    isMesh?: boolean;
    isSkinnedMesh?: boolean;
    isBone?: boolean;
    geometry?: {
      attributes?: { position?: { count: number; getX: (i: number) => number; getY: (i: number) => number; getZ: (i: number) => number } };
      index?: { count: number; getX: (i: number) => number } | null;
    };
    material?: unknown;
    position?: { x: number; y: number; z: number };
    traverse?: (cb: (node: ThreeLikeNode) => void) => void;
  }

  function sampleLiveMeshAndTextures(): {
    sample: Mesh3dSample;
    textures: TextureAssetSpec[];
    footKeyframes: FootKeyframe[];
  } {
    const verts: Vec3[] = [];
    const indices: number[] = [];
    const textures: TextureAssetSpec[] = [];
    const seenTex = new Set<string>();
    let footKeyframes: FootKeyframe[] = [];

    const root = getContentRoot() as ThreeLikeNode | null;
    if (root && typeof root.traverse === 'function') {
      root.updateMatrixWorld?.(true);
      const MAX_SAMPLED_VERTS = 4_000;
      root.traverse((node) => {
        if (node.isMesh && node.geometry?.attributes?.position) {
          const pos = node.geometry.attributes.position;
          const baseOffset = verts.length;
          const step = Math.max(1, Math.ceil(pos.count / MAX_SAMPLED_VERTS));
          const m = node.matrixWorld?.elements;
          for (let i = 0; i < pos.count && verts.length < MAX_SAMPLED_VERTS * 2; i += step) {
            const x = pos.getX(i);
            const y = pos.getY(i);
            const z = pos.getZ(i);
            if (m && m.length === 16) {
              verts.push([
                m[0] * x + m[4] * y + m[8] * z + m[12],
                m[1] * x + m[5] * y + m[9] * z + m[13],
                m[2] * x + m[6] * y + m[10] * z + m[14],
              ]);
            } else {
              verts.push([x, y, z]);
            }
          }
          if (step === 1 && node.geometry.index) {
            const idx = node.geometry.index;
            for (let i = 0; i + 2 < idx.count && indices.length < 18_000; i += 3) {
              indices.push(baseOffset + idx.getX(i), baseOffset + idx.getX(i + 1), baseOffset + idx.getX(i + 2));
            }
          }
          const mats = Array.isArray(node.material) ? node.material : node.material ? [node.material] : [];
          for (const mat of mats) {
            if (!mat || typeof mat !== 'object') continue;
            const rec = mat as Record<string, unknown>;
            for (const slot of ['map', 'normalMap', 'roughnessMap', 'metalnessMap', 'aoMap', 'emissiveMap']) {
              const tex = rec[slot] as { uuid?: string; name?: string; image?: { width?: number; height?: number }; generateMipmaps?: boolean } | null | undefined;
              if (!tex || typeof tex !== 'object') continue;
              const key = tex.uuid || `${node.name ?? 'mesh'}:${slot}`;
              if (seenTex.has(key)) continue;
              seenTex.add(key);
              const w = Number(tex.image?.width ?? 0);
              const h = Number(tex.image?.height ?? 0);
              if (w > 0 && h > 0) {
                textures.push({
                  name: tex.name || `${node.name || 'material'}.${slot}`,
                  width: w,
                  height: h,
                  format: 'rgba8',
                  mipmaps: tex.generateMipmaps !== false,
                });
              }
            }
          }
        }
      });

      // OT-34.20: collect clips via RigPlayer's userData.ottoAnimations convention
      // and evaluate world-space foot poses with AnimationMixer relative to ground.
      footKeyframes = sampleWorldFootKeyframesFromRoot(root, activeClipIndex, threeApi);
    }

    // Fallback to bounding-box corners if scene geometry is still streaming.
    if (verts.length === 0 && topologyStats.bounds) {
      const [bw, bh, bd] = topologyStats.bounds;
      const hx = bw / 2;
      const hz = bd / 2;
      verts.push(
        [-hx, 0, -hz], [hx, 0, -hz], [-hx, bh, -hz], [hx, bh, -hz],
        [-hx, 0, hz], [hx, 0, hz], [-hx, bh, hz], [hx, bh, hz],
      );
    }

    return {
      sample: { label: `${artifact.title} v${versionSeq}`, versionSeq, vertices: verts, indices },
      textures,
      footKeyframes,
    };
  }

  const liveData = $derived.by(() => {
    // Re-evaluate whenever topology, rig clips, Three runtime, active clip, or version changes.
    void topologyStats;
    void subMeshes;
    void rigInfo;
    void threeApi;
    void activeClipIndex;
    void versionSeq;
    return sampleLiveMeshAndTextures();
  });

  // ── OT-34.18: Mesh budget & GPU texture VRAM report ───────────────────────
  let maxTriangles = $state(50_000);
  let maxDrawCalls = $state(16);
  let maxTextureMb = $state(32);
  let editingBudget = $state(false);
  let draftTris = $state(50_000);
  let draftDraws = $state(16);
  let draftTexMb = $state(32);

  function openBudgetEdit(): void {
    draftTris = maxTriangles;
    draftDraws = maxDrawCalls;
    draftTexMb = maxTextureMb;
    editingBudget = true;
  }
  function applyBudgetEdit(): void {
    maxTriangles = Math.max(100, Number(draftTris) || 50_000);
    maxDrawCalls = Math.max(1, Number(draftDraws) || 16);
    maxTextureMb = Math.max(1, Number(draftTexMb) || 32);
    editingBudget = false;
  }
  function cancelBudgetEdit(): void {
    editingBudget = false;
  }

  const budgetReport = $derived.by(() => {
    const spec: MeshAssetSpec = {
      assetId: artifact.id,
      name: artifact.title,
      versionSeq,
      triangles: topologyStats.triangles,
      vertices: topologyStats.vertices,
      drawCalls: Math.max(1, subMeshes.length || topologyStats.subMeshes || 1),
      textures: liveData.textures,
    };
    const limits: MeshBudgetLimits = {
      maxTriangles,
      maxDrawCalls,
      maxTextureMemoryMb: maxTextureMb,
    };
    return reportMeshAndTextureBudget([spec], limits);
  });
  const budgetEntry = $derived(budgetReport.assets[0] ?? null);

  // ── OT-34.17: Matched-camera front & side silhouette snapshot comparison ──
  // Persisted per artifact above both QA tab unmounts and ArtifactView `{#key}` remounts.
  const baselineSnapshot = $derived(qaBaselineStore.get(artifact.id));
  const silhouetteReport = $derived(
    qaBaselineStore.compare(artifact.id, liveData.sample, 32),
  );
  function captureBaseline(): void {
    qaBaselineStore.pin(artifact.id, liveData.sample);
  }
  function clearBaseline(): void {
    qaBaselineStore.clear(artifact.id);
  }

  // ── OT-34.20: Foot-sliding detector against ground plane ──────────────────
  const footSlideReport = $derived(
    liveData.footKeyframes.length >= 2
      ? detectAnimationFootSliding(versionSeq, liveData.footKeyframes, 0, 0.05, 0.08)
      : null,
  );
</script>

<div class="qa" data-testid="s3d-qa-panel">
  <!-- OT-34.18: Mesh & Texture Budget -->
  <section class="qa-sec" aria-label="Mesh and texture budget" data-testid="s3d-qa-budget">
    <div class="qa-h">
      <strong>Mesh &amp; VRAM budget (v{versionSeq})</strong>
      {#if budgetEntry}
        <Badge tone={budgetEntry.overBudget ? 'warn' : 'ok'} label={budgetEntry.overBudget ? 'Over budget' : 'Within budget'} />
      {/if}
      {#if !editingBudget}
        <button type="button" class="btn xs ghost" onclick={openBudgetEdit}>Limits</button>
      {/if}
    </div>
    {#if editingBudget}
      <div class="qa-form">
        <label><span>Max tris</span><input class="input xs mono" type="number" bind:value={draftTris} /></label>
        <label><span>Max draws</span><input class="input xs mono" type="number" bind:value={draftDraws} /></label>
        <label><span>Max VRAM MB</span><input class="input xs mono" type="number" bind:value={draftTexMb} /></label>
        <div class="qa-actions">
          <button type="button" class="btn xs ghost" onclick={cancelBudgetEdit}>Cancel</button>
          <button type="button" class="btn xs primary" onclick={applyBudgetEdit}>Apply</button>
        </div>
      </div>
    {/if}
    {#if budgetEntry}
      <div class="qa-grid mono">
        <span>Triangles: {budgetEntry.triangles.toLocaleString()} ({budgetEntry.triangleBudgetPct}%)</span>
        <span>Draw calls: {budgetEntry.drawCalls}</span>
        <span>Textures: {budgetEntry.textureCount} ({budgetEntry.textureMemoryMb} MB · {budgetEntry.textureBudgetPct}%)</span>
      </div>
      {#if budgetEntry.violations.length > 0}
        <ul class="qa-warns">
          {#each budgetEntry.violations as v (v)}
            <li><Icon name="warning" size={12} /> {v}</li>
          {/each}
        </ul>
      {/if}
    {/if}
  </section>

  <!-- OT-34.17: Matched-camera Front & Side Silhouette Comparison -->
  <section class="qa-sec" aria-label="Silhouette comparison" data-testid="s3d-qa-silhouette">
    <div class="qa-h">
      <strong>Matched-camera silhouette</strong>
      {#if baselineSnapshot}
        <button type="button" class="btn xs ghost" onclick={clearBaseline} data-testid="s3d-silhouette-clear">Cancel</button>
      {:else}
        <button type="button" class="btn xs" onclick={captureBaseline} disabled={liveData.sample.vertices.length === 0} data-testid="s3d-silhouette-pin">
          Pin v{versionSeq} baseline
        </button>
      {/if}
    </div>
    {#if silhouetteReport}
      <p class="dim">Comparing {silhouetteReport.leftLabel} vs {silhouetteReport.rightLabel} (front +Z &amp; side +X ortho cameras)</p>
      <div class="qa-grid mono">
        <span>Front IoU: {(silhouetteReport.front.iou * 100).toFixed(1)}% ({silhouetteReport.front.areaDeltaPct >= 0 ? '+' : ''}{silhouetteReport.front.areaDeltaPct}%)</span>
        <span>Side IoU: {(silhouetteReport.side.iou * 100).toFixed(1)}% ({silhouetteReport.side.areaDeltaPct >= 0 ? '+' : ''}{silhouetteReport.side.areaDeltaPct}%)</span>
        <span>ΔHeight: {silhouetteReport.front.heightDeltaM}m · ΔWidth: {silhouetteReport.front.widthDeltaM}m</span>
      </div>
    {:else}
      <p class="dim">Pin the current revision, then switch versions to compare matched front and side orthographic silhouettes.</p>
    {/if}
  </section>

  <!-- OT-34.16: Cross-scene Generated Media Usage -->
  <section class="qa-sec" aria-label="Scene usage tracking" data-testid="s3d-qa-usage">
    <div class="qa-h">
      <strong>Scene usage</strong>
      {#if assetUsage}
        <Badge
          tone={assetUsage.staleSceneCount > 0 ? 'warn' : assetUsage.unused ? 'neutral' : 'ok'}
          label={assetUsage.unused ? 'Unused' : `${assetUsage.sceneCount} ${assetUsage.sceneCount === 1 ? 'scene' : 'scenes'} · ${assetUsage.totalInstances} inst`}
        />
      {/if}
    </div>
    {#if !assetUsage || assetUsage.scenes.length === 0}
      <p class="dim">Not placed in any 3D scene yet.</p>
    {:else}
      {#if assetUsage.staleSceneCount > 0}
        <p class="warn-txt"><Icon name="warning" size={12} /> {assetUsage.staleSceneCount} {assetUsage.staleSceneCount === 1 ? 'scene pins' : 'scenes pin'} an older version behind head v{assetUsage.headVersionSeq}.</p>
      {/if}
      <ul class="qa-list">
        {#each assetUsage.scenes as sc (`${sc.sceneId}:${sc.referencedVersionSeq}`)}
          <li>
            <button type="button" class="linkish" onclick={() => openArtifact(sc.sceneId)}>{sc.sceneTitle}</button>
            <span class="mono dim">×{sc.instanceCount}</span>
            <Badge
              tone={sc.referencedVersionSeq < assetUsage.headVersionSeq ? 'warn' : 'neutral'}
              label="v{sc.referencedVersionSeq}"
            />
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <!-- OT-34.20: Animation Foot-Sliding Detector -->
  <section class="qa-sec" aria-label="Animation foot sliding check" data-testid="s3d-qa-footslide">
    <div class="qa-h">
      <strong>Foot-sliding check</strong>
      {#if footSlideReport}
        <Badge
          tone={footSlideReport.clean ? 'ok' : 'warn'}
          label={footSlideReport.clean ? 'Planted' : `${footSlideReport.slideCount} slide ${footSlideReport.slideCount === 1 ? 'interval' : 'intervals'}`}
        />
      {/if}
    </div>
    {#if rigInfo.clips.length === 0}
      <p class="dim">No animation clips in this asset.</p>
    {:else if !footSlideReport}
      <p class="dim">Clip “{rigInfo.clips[activeClipIndex]?.name ?? rigInfo.clips[0]?.name}” has no labeled foot/ankle translation tracks.</p>
    {:else if footSlideReport.clean}
      <p class="dim">No planted foot sliding detected against ground plane (y = {footSlideReport.groundY}m).</p>
    {:else}
      <ul class="qa-warns">
        {#each footSlideReport.segments as seg (`${seg.foot}:${seg.startSec}`)}
          <li>
            <Icon name="warning" size={12} />
            <span class="mono">{seg.foot}</span> {seg.startSec}s–{seg.endSec}s · {seg.slideDistanceM}m ({seg.severity})
          </li>
        {/each}
      </ul>
    {/if}
  </section>
</div>

<style>
  .qa {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 12px;
    font-size: var(--fs-s);
  }
  .qa-sec {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-block-end: 12px;
    border-block-end: 1px solid var(--border);
  }
  .qa-sec:last-child {
    border-block-end: 0;
  }
  .qa-h {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .qa-h strong {
    flex: 1;
    min-inline-size: 0;
  }
  .qa-grid {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .qa-form {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 6px;
  }
  .qa-form label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .qa-actions {
    grid-column: 1 / -1;
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
  .qa-list,
  .qa-warns {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
  }
  .qa-list li {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .qa-warns li,
  .warn-txt {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    color: var(--warning);
    margin: 0;
    font-size: var(--fs-xs);
  }
  .dim {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .linkish {
    background: none;
    border: 0;
    padding: 0;
    font: inherit;
    color: var(--text);
    cursor: pointer;
    flex: 1;
    text-align: start;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .linkish:hover {
    color: var(--accent-text);
    text-decoration: underline;
  }
</style>
