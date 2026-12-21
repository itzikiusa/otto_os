import test from 'node:test';
import assert from 'node:assert/strict';
import * as THREE from 'three';

import {
  buildSceneMediaPlacements,
  collectAnimationClipsFromRoot,
  detectAnimationFootSliding,
  sampleWorldFootKeyframesFromRoot,
  SilhouetteBaselineStore,
  trackGeneratedMediaUsage,
  type Mesh3dSample,
  type ThreePoseEvalApi,
} from '../src/modules/design-hall/studio3d/mediaQa.ts';

// ---------------------------------------------------------------------------
// OT-34.16 — Count actual scene placements, exclude derived_from & references
// ---------------------------------------------------------------------------

test('OT-34.16: buildSceneMediaPlacements counts two scenes and excludes derived copies & references', () => {
  const model = { id: 'model-hero', title: 'Hero Mech', head_seq: 3, approved_version_id: 'mv2' };
  const usedIn = [
    {
      link: { src_artifact_id: 'scene-a', rel: 'embeds', policy: 'pinned', pinned_version_id: 'mv1' },
      other: { id: 'scene-a', title: 'Hangar Scene', format: 'scene3d' },
      label: 'Hangar Scene',
    },
    {
      link: { src_artifact_id: 'scene-a', rel: 'embeds', policy: 'pinned', pinned_version_id: 'mv1' },
      other: { id: 'scene-a', title: 'Hangar Scene', format: 'scene3d' },
      label: 'Hangar Scene',
    },
    {
      link: { src_artifact_id: 'scene-b', rel: 'embeds', policy: 'follow_latest', pinned_version_id: null },
      other: { id: 'scene-b', title: 'Battlefield Scene', format: 'scene3d' },
      label: 'Battlefield Scene',
    },
    // Provenance / reference links that are NOT scene placements:
    {
      link: { src_artifact_id: 'model-derived', rel: 'derived_from', policy: 'pinned', pinned_version_id: 'mv1' },
      other: { id: 'model-derived', title: 'Hero Mech Copy', format: 'model' },
      label: 'Hero Mech Copy',
    },
    {
      link: { src_artifact_id: 'doc-ref', rel: 'references', policy: 'pinned', pinned_version_id: 'mv2' },
      other: { id: 'doc-ref', title: 'Art Direction Doc', format: 'html' },
      label: 'Art Direction Doc',
    },
  ];
  const seqOf = (vid: string) => (vid === 'mv1' ? 1 : vid === 'mv2' ? 2 : 3);
  const placements = buildSceneMediaPlacements(model, 3, usedIn, seqOf);
  const ledger = trackGeneratedMediaUsage(
    [{ assetId: model.id, title: model.title, kind: '3d', headVersionSeq: 3, availableVersions: [1, 2, 3] }],
    placements,
  );

  assert.equal(ledger.assets.length, 1);
  assert.equal(ledger.assets[0].sceneCount, 2, 'must count only the 2 actual scene placements');
  assert.equal(ledger.assets[0].totalInstances, 3, '2 instances in Hangar + 1 in Battlefield');
  assert.equal(ledger.assets[0].staleSceneCount, 1, 'Hangar pins v1 behind head v3');
  assert.deepEqual(
    ledger.assets[0].scenes.map((s) => s.sceneId).sort(),
    ['scene-a', 'scene-b'],
  );

  // Unused model with only a derived copy must report unused (0 scenes, 0 instances).
  const derivedOnly = buildSceneMediaPlacements(model, 3, [usedIn[3], usedIn[4]], seqOf);
  const unusedLedger = trackGeneratedMediaUsage(
    [{ assetId: model.id, title: model.title, kind: '3d', headVersionSeq: 3, availableVersions: [1, 2, 3] }],
    derivedOnly,
  );
  assert.equal(unusedLedger.assets[0].unused, true);
  assert.equal(unusedLedger.assets[0].sceneCount, 0);
  assert.equal(unusedLedger.assets[0].totalInstances, 0);
});

// ---------------------------------------------------------------------------
// OT-34.17 — Per-artifact silhouette baseline survives QA unmount & Studio3D rekey
// ---------------------------------------------------------------------------

test('OT-34.17: SilhouetteBaselineStore persists pinned v1 across remount to v2, compares, and clears', () => {
  const store = new SilhouetteBaselineStore();
  const boxVerts = (w: number, h: number, d: number): [number, number, number][] => [
    [-w / 2, 0, -d / 2], [w / 2, 0, -d / 2], [w / 2, h, -d / 2], [-w / 2, h, -d / 2],
    [-w / 2, 0, d / 2], [w / 2, 0, d / 2], [w / 2, h, d / 2], [-w / 2, h, d / 2],
  ];
  const sampleV1: Mesh3dSample = { label: 'Mech v1', versionSeq: 1, vertices: boxVerts(1, 2, 1) };
  const sampleV2: Mesh3dSample = { label: 'Mech v2', versionSeq: 2, vertices: boxVerts(1.6, 2.8, 1.2) };

  // 1. Pin v1 in QA panel.
  store.pin('art-3d', sampleV1);
  assert.equal(store.get('art-3d')?.versionSeq, 1);

  // 2. Simulate QA panel unmounting (switch to Versions) and Studio3D remounting on v2.
  const persisted = store.get('art-3d');
  assert.ok(persisted, 'v1 baseline must survive QA unmount and Studio3D version remount');
  assert.equal(persisted.versionSeq, 1);

  // 3. Return to QA and compare v1 baseline against live v2.
  const report = store.compare('art-3d', sampleV2, 32);
  assert.ok(report);
  assert.equal(report.leftLabel, 'Mech v1');
  assert.equal(report.rightLabel, 'Mech v2');
  assert.ok(report.front.iou < 0.95, `expected silhouette difference between v1 and v2, got IoU ${report.front.iou}`);
  assert.ok(report.front.heightDeltaM > 0.5);

  // 4. Clear baseline.
  store.clear('art-3d');
  assert.equal(store.get('art-3d'), null);
  assert.equal(store.compare('art-3d', sampleV2, 32), null);
});

// ---------------------------------------------------------------------------
// OT-34.20 — Real cloned Scene3DViewport root samples userData.ottoAnimations
//            in world space via AnimationMixer (sliding v1 vs corrected v2)
// ---------------------------------------------------------------------------

function buildSimulatedViewportContentRoot(clip: THREE.AnimationClip): THREE.Group {
  const content = new THREE.Group();
  const holder = new THREE.Group();
  // Simulate scene placement offset so world-space evaluation is exercised.
  holder.position.set(1.5, 0, -0.5);

  const model = new THREE.Group();
  model.name = 'CharacterGLB';
  const hips = new THREE.Bone();
  hips.name = 'Hips';
  const leftFoot = new THREE.Bone();
  leftFoot.name = 'LeftFoot';
  hips.add(leftFoot);
  model.add(hips);
  // Exact convention used by loadModelAsset & Scene3DViewport.spawnGltf:
  model.userData.ottoAnimations = [clip];

  holder.add(model);
  content.add(holder);

  // Exact Scene3DViewport.contentRoot() behavior: fresh Group wrapping content.clone(true)
  // (notice `root.animations` is EMPTY — clips live on cloned child's userData.ottoAnimations!).
  const root = new THREE.Group();
  root.name = 'scene3d';
  root.add(content.clone(true));
  return root;
}

test('OT-34.20: cloned Scene3DViewport root evaluates world-space foot sliding (v1 slides, v2 clean)', () => {
  // v1: LeftFoot stays on ground (y=0) while sliding horizontally by 0.6m over 1.0s!
  const slidingClip = new THREE.AnimationClip('Walk_v1', 1.0, [
    new THREE.VectorKeyframeTrack(
      'LeftFoot.position',
      [0, 0.5, 1.0],
      [0, 0, 0, 0.3, 0, 0, 0.6, 0, 0],
    ),
  ]);
  const rootV1 = buildSimulatedViewportContentRoot(slidingClip);
  assert.equal(rootV1.animations.length, 0, 'wrapper Group has empty root.animations just like Scene3DViewport');

  const collectedV1 = collectAnimationClipsFromRoot(rootV1 as unknown as Parameters<typeof collectAnimationClipsFromRoot>[0]);
  assert.ok(collectedV1 && collectedV1.clips.length === 1);

  const keyframesV1 = sampleWorldFootKeyframesFromRoot(
    rootV1 as unknown as Parameters<typeof sampleWorldFootKeyframesFromRoot>[0],
    0,
    THREE as unknown as ThreePoseEvalApi,
  );
  assert.ok(keyframesV1.length >= 3, `expected world-space foot keyframes, got ${keyframesV1.length}`);
  // World-space X must include holder.position.x === 1.5!
  assert.ok(Math.abs(keyframesV1[0].position[0] - 1.5) < 1e-4);
  assert.ok(Math.abs(keyframesV1[keyframesV1.length - 1].position[0] - 2.1) < 1e-3);

  const reportV1 = detectAnimationFootSliding(1, keyframesV1, 0, 0.05, 0.08);
  assert.equal(reportV1.clean, false, 'sliding v1 must be flagged');
  assert.ok(reportV1.slideCount >= 1);
  assert.ok(reportV1.totalSlideDistanceM >= 0.5, `expected >= 0.5m slide, got ${reportV1.totalSlideDistanceM}`);

  // v2: Corrected walk cycle — foot stays planted at x=0 during stance (0..0.4s),
  // lifts off the ground (y=0.25m) while swinging forward (0.5..0.8s), then plants at x=0.6 (0.9..1.0s).
  const fixedClip = new THREE.AnimationClip('Walk_v2', 1.0, [
    new THREE.VectorKeyframeTrack(
      'LeftFoot.position',
      [0, 0.4, 0.5, 0.8, 0.9, 1.0],
      [
        0, 0, 0,
        0, 0, 0,
        0.15, 0.25, 0,
        0.5, 0.25, 0,
        0.6, 0, 0,
        0.6, 0, 0,
      ],
    ),
  ]);
  const rootV2 = buildSimulatedViewportContentRoot(fixedClip);
  const keyframesV2 = sampleWorldFootKeyframesFromRoot(
    rootV2 as unknown as Parameters<typeof sampleWorldFootKeyframesFromRoot>[0],
    0,
    THREE as unknown as ThreePoseEvalApi,
  );
  const reportV2 = detectAnimationFootSliding(2, keyframesV2, 0, 0.05, 0.08);
  assert.equal(reportV2.clean, true, `corrected v2 must be clean, got segments: ${JSON.stringify(reportV2.segments)}`);
  assert.equal(reportV2.slideCount, 0);
});
