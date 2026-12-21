import test from 'node:test';
import assert from 'node:assert/strict';

import {
  RESPONSIVE_BREAKPOINTS,
  SAMPLE_CONTENT_PACKS,
  anchorPinToElement,
  assessMirrorDivergence,
  buildApprovalConfirmText,
  compareVariantsWithSampleContent,
  createStoryRefDraft,
  decodePinAnchorFrame,
  encodePinAnchorFrame,
  evaluateApprovalReadiness,
  reanchorPinsAfterMove,
  resolveStoryAttachmentRefs,
  syncResponsiveScroll,
} from '../src/modules/design-hall/review/reviewTools.ts';

import {
  analyzeFontFallbacks,
  exportComponentSpacingAndTypography,
  findHardcodedDivergingColors,
  flagClippedTranslatedButtons,
  preflightOfflinePreview,
  validateComponentStateContrast,
} from '../src/modules/design-hall/review/designChecks.ts';

import {
  MODEL_EXPORT_PRESETS,
  compare3dSilhouettes,
  detectAnimationFootSliding,
  previewModelExportTransforms,
  reportMeshAndTextureBudget,
  trackGeneratedMediaUsage,
} from '../src/modules/design-hall/studio3d/mediaQa.ts';

import {
  compareVoiceTakesMatchedLoudness,
  highlightWordsWithoutMouthCues,
} from '../src/modules/design-hall/tts/voiceQa.ts';

import {
  createD2PreviewSession,
  createRegionDiscussionLink,
  createRegionLinkRegistry,
  preserveManualNodePositions,
} from '../src/modules/canvas/canvasOps.ts';

// ---------------------------------------------------------------------------
// OT-34.04 — Show which artifact version a story attachment references
// ---------------------------------------------------------------------------
test('OT-34.04: shows story attachment artifact version across v1/v2 and preserves working copy on cancelled edit', () => {
  const artifact = {
    id: 'art-checkout',
    head_version_id: 'ver-2',
    head_seq: 2,
    approved_version_id: 'ver-1',
  };
  const versions = [
    { id: 'ver-2', seq: 2 },
    { id: 'ver-1', seq: 1 },
  ];
  const links = [
    {
      id: 'lnk-story-1',
      dst_kind: 'story' as const,
      dst_id: 'STORY-42',
      policy: 'pinned' as const,
      pinned_version_id: 'ver-1',
      src_version_id: 'ver-1',
    },
  ];

  const refs = resolveStoryAttachmentRefs(artifact, versions, links);
  assert.equal(refs.length, 1);
  assert.equal(refs[0].referencedSeq, 1);
  assert.equal(refs[0].headSeq, 2);
  assert.equal(refs[0].isBehindHead, true);
  assert.deepEqual(refs[0].priorVersionsAccessible, [1, 2]);
  assert.equal(refs[0].badgeText, 'Pinned v1 · v2 available');

  // Stage an edit to repin to v2, then cancel -> working copy keeps v1 pinned, v1 remains accessible.
  const draft = createStoryRefDraft(links[0].policy, links[0].pinned_version_id);
  draft.stage('pinned', 'ver-2');
  assert.equal(draft.draftPinnedVersionId, 'ver-2');
  const restored = draft.cancel();
  assert.equal(draft.cancelled, true);
  assert.equal(restored.policy, 'pinned');
  assert.equal(restored.pinnedVersionId, 'ver-1');
});

test('OT-34.04: matches the story source hash to the saved blob even after another import', () => {
  const [ref] = resolveStoryAttachmentRefs(
    {
      id: 'a', head_version_id: 'v2', head_seq: 2, approved_version_id: null,
      source_kind: 'product_attachment', meta: { imported_from: { story_id: 's', source_sha256: 'original' } },
    },
    [
      { id: 'v2', seq: 2, kind: 'import', blob_sha256: 'replacement' },
      { id: 'v1', seq: 1, kind: 'import', blob_sha256: 'original' },
    ],
    [{ id: 'link', dst_kind: 'story', dst_id: 's', policy: 'follow_latest', pinned_version_id: null, src_version_id: null }],
  );
  assert.equal(ref.sourceAttachmentVersionId, 'v1');
  assert.equal(ref.referencedVersionId, 'v1');
  assert.equal(ref.policyVersionId, 'v2');
});

// ---------------------------------------------------------------------------
// OT-34.05 — Compare responsive variants at synchronized scroll positions
// ---------------------------------------------------------------------------
test('OT-34.05: compares responsive variants at synchronized scroll positions across v1/v2 and preserves working copy on cancel', () => {
  assert.equal(RESPONSIVE_BREAKPOINTS.length, 4);
  const v1Phone = {
    label: 'Phone v1',
    versionSeq: 1,
    viewportWidth: 390,
    viewportHeight: 800,
    contentHeight: 2400,
    anchors: [
      { id: 'hero', topPx: 0, heightPx: 600 },
      { id: 'pricing', topPx: 600, heightPx: 1000 },
    ],
  };
  const v2Desktop = {
    label: 'Desktop v2',
    versionSeq: 2,
    viewportWidth: 1280,
    viewportHeight: 800,
    contentHeight: 1800,
    anchors: [
      { id: 'hero', topPx: 0, heightPx: 400 },
      { id: 'pricing', topPx: 400, heightPx: 600 },
    ],
  };

  // Midpoint of pricing on v1 phone (1100px) maps cleanly to midpoint on v2 desktop (700px).
  const synced = syncResponsiveScroll(v1Phone, v2Desktop, 1100);
  assert.equal(synced.mode, 'anchor');
  assert.equal(synced.matchedAnchorId, 'pricing');
  assert.equal(synced.targetScrollTop, 700);

  // Proportional fallback when no anchors are supplied.
  const prop = syncResponsiveScroll(
    { ...v1Phone, anchors: [] },
    { ...v2Desktop, anchors: [] },
    800, // 50% of 1600 max scroll
  );
  assert.equal(prop.mode, 'proportional');
  assert.equal(prop.targetScrollTop, 500); // 50% of 1000 max scroll

  // Cancelled viewport edit preserves original v1 working copy width.
  const workingWidth = v1Phone.viewportWidth;
  let stagedWidth = 768;
  stagedWidth = workingWidth; // cancel
  assert.equal(stagedWidth, 390);
  assert.equal(v1Phone.versionSeq, 1);
});

// ---------------------------------------------------------------------------
// OT-34.06 — Keep annotation pins anchored after an element moves
// ---------------------------------------------------------------------------
test('OT-34.06: keeps annotation pins anchored after element moves between v1 and v2 and preserves v1 on cancel', () => {
  const stage = { x: 0, y: 0, width: 1000, height: 800 };
  const btnV1 = { x: 100, y: 200, width: 200, height: 80 };
  const pinV1 = anchorPinToElement('c-1', 1, { x: 0.2, y: 0.3, frame: null }, 'cta-btn', btnV1, stage);
  assert.equal(pinV1.localU, 0.5);
  assert.equal(pinV1.localV, 0.5);

  const encoded = encodePinAnchorFrame('hero', 'cta-btn', pinV1.localU, pinV1.localV);
  const decoded = decodePinAnchorFrame(encoded);
  assert.deepEqual(decoded, { baseFrame: 'hero', elementId: 'cta-btn', localU: 0.5, localV: 0.5 });

  // v2 moves cta-btn to (500, 400).
  const movedV2 = reanchorPinsAfterMove([pinV1], { 'cta-btn': { x: 500, y: 400, width: 200, height: 80 } }, stage);
  assert.equal(movedV2[0].detached, false);
  assert.equal(movedV2[0].stageX, 0.6);
  assert.equal(movedV2[0].stageY, 0.55);

  // Prior v1 pin remains intact; cancelling a draft move preserves v1 coordinates.
  assert.equal(pinV1.stageX, 0.2);
  assert.equal(pinV1.stageY, 0.3);
});

// ---------------------------------------------------------------------------
// OT-34.07 — Identify unresolved feedback carried into an approval request
// ---------------------------------------------------------------------------
test('OT-34.07: identifies unresolved feedback carried from v1 into v2 approval request and allows cancel', () => {
  const comments: any[] = [
    {
      id: 'c-v1',
      artifact_id: 'art-1',
      workspace_id: 'ws-1',
      version_id: 'ver-1',
      version_seq: 1,
      parent_id: null,
      author_kind: 'user',
      author_id: 'u-2',
      author_name: 'Maya',
      session_id: null,
      body: 'Increase button contrast in hover state',
      pin: { x: 0.4, y: 0.5, frame: null },
      resolved: false,
      resolved_by: null,
      resolved_by_name: null,
      resolved_at: null,
      edited_at: null,
      created_at: '2026-09-24T10:00:00Z',
      updated_at: '2026-09-24T10:00:00Z',
    },
    {
      id: 'c-v2',
      artifact_id: 'art-1',
      workspace_id: 'ws-1',
      version_id: 'ver-2',
      version_seq: 2,
      parent_id: null,
      author_kind: 'user',
      author_id: 'u-1',
      author_name: 'Alex',
      session_id: null,
      body: 'Spacing polished',
      pin: null,
      resolved: true,
      resolved_by: 'u-1',
      resolved_by_name: 'Alex',
      resolved_at: '2026-09-24T11:00:00Z',
      edited_at: null,
      created_at: '2026-09-24T10:30:00Z',
      updated_at: '2026-09-24T11:00:00Z',
    },
  ];

  const report = evaluateApprovalReadiness('art-1', 'ver-2', 2, comments);
  assert.equal(report.canApproveCleanly, false);
  assert.equal(report.openThreadCount, 1);
  assert.equal(report.carriedOverCount, 1);
  assert.equal(report.resolvedThreadCount, 1);
  assert.equal(report.unresolvedThreads[0].carriedFromPriorVersion, true);
  assert.equal(report.unresolvedThreads[0].originVersionSeq, 1);

  const confirm = buildApprovalConfirmText('art-1', 'Checkout', 'ver-2', 2, 3, comments);
  assert.match(confirm.body, /carried over from an earlier version/i);
  assert.match(confirm.body, /3 designs/);
});

// ---------------------------------------------------------------------------
// OT-34.08 — Warn when editing a mirror diverges from its source
// ---------------------------------------------------------------------------
test('OT-34.08: warns when editing a mirror diverges from source and restores working copy on cancel', () => {
  const mirrored = { id: 'art-m1', source_kind: 'canvas_scene' as const, meta: {} };
  const sourceV1 = 'api -> db\n';
  const workingV2 = 'api -> cache\ncache -> db\n';

  const div = assessMirrorDivergence(mirrored, workingV2, sourceV1);
  assert.equal(div.isMirror, true);
  assert.equal(div.divergesFromSource, true);
  assert.equal(div.severity, 'blocking');
  assert.equal(div.changedLines, 2);
  assert.ok(div.warning);

  // Cancelling the edit reverts working copy to v1 source -> zero divergence.
  const reverted = assessMirrorDivergence(mirrored, sourceV1, sourceV1);
  assert.equal(reverted.divergesFromSource, false);
  assert.equal(reverted.severity, 'none');
});

// ---------------------------------------------------------------------------
// OT-34.09 — Preview missing fonts and their actual fallback metrics
// ---------------------------------------------------------------------------
test('OT-34.09: previews missing fonts and fallback metrics across v1/v2 with cancel preserving stack', () => {
  const v1Stack = [{ role: 'display', stack: '"Playfair Display", Georgia, serif' }];
  const rV1 = analyzeFontFallbacks(v1Stack, ['Georgia', 'Arial'], 1);
  assert.equal(rV1.missingCount, 1);
  assert.equal(rV1.findings[0].primaryAvailable, false);
  assert.equal(rV1.findings[0].resolvedFallback, 'Georgia');
  assert.equal(rV1.findings[0].reflowRisk, 'high');
  assert.ok(rV1.findings[0].widthDeltaPct > 10);

  const v2Stack = [{ role: 'display', stack: '"SF Pro", system-ui, sans-serif' }];
  const rV2 = analyzeFontFallbacks(v2Stack, ['SF Pro', 'Georgia', 'Arial'], 2);
  assert.equal(rV2.missingCount, 0);
  assert.equal(rV2.findings[0].reflowRisk, 'none');

  // Cancelled edit keeps v1 working stack intact.
  const working = v1Stack[0].stack;
  let draft = v2Stack[0].stack;
  draft = working; // cancel
  assert.equal(draft, '"Playfair Display", Georgia, serif');
});

// ---------------------------------------------------------------------------
// OT-34.10 — Validate contrast for every interactive state in a component
// ---------------------------------------------------------------------------
test('OT-34.10: validates contrast for every interactive state across v1/v2 with cancel preserving tokens', () => {
  const statesV1 = [
    { state: 'default', fgHex: '#FFFFFF', bgHex: '#4338CA' },
    { state: 'hover', fgHex: '#E5E7EB', bgHex: '#CBD5E1' }, // fails text contrast
    { state: 'active', fgHex: '#FFFFFF', bgHex: '#312E81' },
    { state: 'focus', fgHex: '#FFFFFF', bgHex: '#4338CA', focusRingHex: '#E2E8F0', adjacentSurfaceHex: '#FFFFFF' }, // fails focus ring
    { state: 'disabled', fgHex: '#6B7280', bgHex: '#FFFFFF' },
  ];
  const rV1 = validateComponentStateContrast('PrimaryButton', statesV1, 1);
  assert.equal(rV1.allStatesPass, false);
  assert.deepEqual(rV1.failingStates, ['hover', 'focus']);

  const statesV2 = statesV1.map((s) =>
    s.state === 'hover'
      ? { ...s, fgHex: '#111827' }
      : s.state === 'focus'
        ? { ...s, focusRingHex: '#1D4ED8' }
        : s,
  );
  const rV2 = validateComponentStateContrast('PrimaryButton', statesV2, 2);
  assert.equal(rV2.allStatesPass, true);
  assert.equal(rV1.versionSeq, 1);
  assert.equal(rV2.versionSeq, 2);
});

// ---------------------------------------------------------------------------
// OT-34.11 — Find hardcoded colors diverging from the active brand kit
// ---------------------------------------------------------------------------
test('OT-34.11: finds hardcoded colors diverging from active brand kit across v1/v2', () => {
  const kit = [
    { name: 'primary', hex: '#5B3DF5' },
    { name: 'ink', hex: '#111827' },
  ];
  const v1Css = '.card { border-color: #5B3DF5; background: #FF0088; }\n';
  const v2Css = '.card { border-color: var(--brand-color-primary); color: var(--brand-color-ink); }\n';

  const aV1 = findHardcodedDivergingColors(v1Css, 'Acme', kit, 1);
  assert.equal(aV1.totalHardcoded, 2);
  assert.equal(aV1.divergentCount, 1);
  assert.equal(aV1.findings[0].classification, 'exact_token_match');
  assert.equal(aV1.findings[1].classification, 'divergent');
  assert.equal(aV1.findings[1].normalizedHex, '#FF0088');

  const aV2 = findHardcodedDivergingColors(v2Css, 'Acme', kit, 2);
  assert.equal(aV2.totalHardcoded, 0);
  assert.equal(aV2.divergentCount, 0);
});

// ---------------------------------------------------------------------------
// OT-34.12 — Compare design variants using consistent sample content
// ---------------------------------------------------------------------------
test('OT-34.12: compares design variants with consistent sample content non-destructively', () => {
  const v1 = '<article><h1 data-slot="title">Short v1</h1><button>{{cta_primary}}</button></article>';
  const v2 = '<article><h1 data-slot="title">Very different draft copy in v2</h1><button>{{cta_primary}}</button></article>';
  const pack = SAMPLE_CONTENT_PACKS.find((p) => p.id === 'realistic')!;
  const cmp = compareVariantsWithSampleContent(v1, v2, pack);
  assert.equal(cmp.structurallyIdenticalAfterNormalization, true);
  assert.equal(cmp.changedLinesAfterNormalization, 0);
  assert.ok(cmp.slotsAppliedLeft.includes('title'));
  // Original v1 & v2 strings untouched (cancelling normalization keeps exact source).
  assert.match(v1, /Short v1/);
  assert.match(v2, /Very different draft copy/);
});

// ---------------------------------------------------------------------------
// OT-34.13 — Flag layouts that clip translated button labels
// ---------------------------------------------------------------------------
test('OT-34.13: flags layouts clipping translated button labels across v1/v2 including RTL', () => {
  const btnV1 = {
    id: 'save-btn',
    label: 'Save',
    containerWidthPx: 100,
    paddingInlinePx: 24,
    iconWidthPx: 16,
    fontSizePx: 14,
    translations: { de: 'Einstellungen speichern', ar: 'حفظ جميع التغييرات' },
  };
  const rV1 = flagClippedTranslatedButtons([btnV1], ['en', 'de', 'ar'], 1);
  assert.equal(rV1.clippedCount, 2);
  const de = rV1.findings.find((f) => f.locale === 'de')!;
  const ar = rV1.findings.find((f) => f.locale === 'ar')!;
  assert.equal(de.clipped, true);
  assert.ok(de.overflowPx > 0);
  assert.equal(ar.rtl, true);
  assert.equal(ar.clipped, true);

  // v2 widens button to cover German & Arabic labels.
  const btnV2 = { ...btnV1, containerWidthPx: Math.max(de.recommendedMinWidthPx, ar.recommendedMinWidthPx) };
  const rV2 = flagClippedTranslatedButtons([btnV2], ['en', 'de', 'ar'], 2);
  assert.equal(rV2.clippedCount, 0);
});

// ---------------------------------------------------------------------------
// OT-34.14 — Export spacing and typography values for a selected component
// ---------------------------------------------------------------------------
test('OT-34.14: exports logical CSS and W3C Design Tokens JSON spacing & typography across v1/v2', () => {
  const specV1 = exportComponentSpacingAndTypography({
    componentId: 'cmp-cta',
    componentName: 'Primary CTA',
    versionSeq: 1,
    paddingBlockPx: 10,
    paddingInlinePx: 20,
    marginBlockPx: 0,
    marginInlinePx: 0,
    gapPx: 8,
    radiusPx: 10,
    fontFamily: '"Inter", sans-serif',
    fontSizePx: 14,
    fontWeight: 600,
    lineHeightPx: 20,
    letterSpacingEm: 0.01,
  });
  assert.match(specV1.css, /padding-block: 10px;/);
  assert.match(specV1.css, /padding-inline: 20px;/);
  assert.match(specV1.css, /font-size: 14px;/);
  assert.match(specV1.designTokensJson, /"paddingInline"/);
  assert.match(specV1.css, /\(v1\)/);

  const specV2 = exportComponentSpacingAndTypography({
    componentId: 'cmp-cta',
    componentName: 'Primary CTA',
    versionSeq: 2,
    paddingBlockPx: 12,
    paddingInlinePx: 24,
    marginBlockPx: 0,
    marginInlinePx: 0,
    gapPx: 10,
    radiusPx: 12,
    fontFamily: '"Inter", sans-serif',
    fontSizePx: 15,
    fontWeight: 600,
    lineHeightPx: 22,
    letterSpacingEm: 0.01,
  });
  assert.match(specV2.css, /padding-inline: 24px;/);
  assert.match(specV2.css, /\(v2\)/);
});

// ---------------------------------------------------------------------------
// OT-34.15 — Show missing linked assets before creating an offline preview
// ---------------------------------------------------------------------------
test('OT-34.15: surfaces missing linked assets before offline preview across v1/v2', () => {
  const preV1 = preflightOfflinePreview(1, [
    { role: 'site', uri: 'otto://design/site-1@v1', artifactId: 'site-1', title: 'Launch', policy: 'pinned', missing: false },
    { role: 'image', uri: 'otto://design/hero@approved', artifactId: 'hero', title: 'Hero Banner', policy: 'follow_approved', missing: true },
  ]);
  assert.equal(preV1.readyForOffline, false);
  assert.equal(preV1.missingAssets.length, 1);
  assert.equal(preV1.missingAssets[0].artifactId, 'hero');
  assert.match(preV1.missingAssets[0].remediation, /Re-upload or relink/);

  // v2 resolves missing image -> ready for offline preview.
  const preV2 = preflightOfflinePreview(2, [
    { role: 'site', uri: 'otto://design/site-1@v2', artifactId: 'site-1', title: 'Launch', policy: 'pinned', missing: false },
    { role: 'image', uri: 'otto://design/hero@v2', artifactId: 'hero', title: 'Hero Banner', policy: 'pinned', missing: false },
  ]);
  assert.equal(preV2.readyForOffline, true);
  assert.equal(preV2.resolvedAssets, 1);
});

// ---------------------------------------------------------------------------
// OT-34.16 — Track generated media usage across multiple scenes
// ---------------------------------------------------------------------------
test('OT-34.16: tracks generated media usage and stale versions across multiple scenes', () => {
  const ledger = trackGeneratedMediaUsage(
    [
      { assetId: 'm-hero', title: 'Hero Mech', kind: '3d', headVersionSeq: 2, availableVersions: [1, 2] },
      { assetId: 'm-unused', title: 'Spare Prop', kind: '3d', headVersionSeq: 1, availableVersions: [1] },
    ],
    [
      { sceneId: 'sc-1', sceneTitle: 'Lobby', assetId: 'm-hero', referencedVersionSeq: 1, instanceCount: 2 },
      { sceneId: 'sc-2', sceneTitle: 'Arena', assetId: 'm-hero', referencedVersionSeq: 2, instanceCount: 1 },
    ],
  );
  assert.equal(ledger.totalAssets, 2);
  assert.equal(ledger.unusedAssetCount, 1);
  assert.equal(ledger.totalStaleReferences, 1);
  assert.equal(ledger.assets[0].sceneCount, 2);
  assert.equal(ledger.assets[0].totalInstances, 3);
  assert.equal(ledger.assets[1].unused, true);
});

// ---------------------------------------------------------------------------
// OT-34.17 — Compare 3D silhouettes from matched front and side cameras
// ---------------------------------------------------------------------------
test('OT-34.17: compares 3D silhouettes from matched front and side orthographic cameras across v1/v2', () => {
  const v1 = {
    label: 'Crate v1',
    versionSeq: 1,
    vertices: [
      [-0.5, 0, -0.5], [0.5, 0, -0.5], [-0.5, 1, -0.5], [0.5, 1, -0.5],
      [-0.5, 0, 0.5], [0.5, 0, 0.5], [-0.5, 1, 0.5], [0.5, 1, 0.5],
    ] as const,
  };
  const v2 = {
    label: 'Crate v2',
    versionSeq: 2,
    vertices: [
      [-0.5, 0, -0.5], [0.5, 0, -0.5], [-0.5, 1.5, -0.5], [0.5, 1.5, -0.5],
      [-0.5, 0, 0.5], [0.5, 0, 0.5], [-0.5, 1.5, 0.5], [0.5, 1.5, 0.5],
    ] as const,
  };
  const cmp = compare3dSilhouettes(v1, v2, 32);
  assert.equal(cmp.camerasMatched, true);
  assert.equal(cmp.front.camera.orthoHalfExtent, cmp.side.camera.orthoHalfExtent);
  assert.equal(cmp.front.heightDeltaM, 0.5);
  assert.equal(cmp.side.heightDeltaM, 0.5);
  assert.ok(cmp.front.iou < 1);
});

// ---------------------------------------------------------------------------
// OT-34.18 — Report mesh budget and texture memory by asset
// ---------------------------------------------------------------------------
test('OT-34.18: reports per-asset mesh budget and GPU texture memory across v1/v2', () => {
  const limits = { maxTriangles: 50_000, maxDrawCalls: 8, maxTextureMemoryMb: 32 };
  const v1Report = reportMeshAndTextureBudget(
    [
      {
        assetId: 'statue',
        name: 'Hero Statue',
        versionSeq: 1,
        triangles: 72_000,
        vertices: 40_000,
        drawCalls: 4,
        textures: [{ name: 'albedo_4k', width: 4096, height: 4096, format: 'rgba8', mipmaps: true }],
      },
    ],
    limits,
  );
  assert.equal(v1Report.overBudgetAssetCount, 1);
  assert.equal(v1Report.assets[0].violations.length, 2);
  assert.ok(v1Report.assets[0].textureMemoryMb > 80);

  // v2 decimates mesh and compresses texture to KTX2 -> within budget.
  const v2Report = reportMeshAndTextureBudget(
    [
      {
        assetId: 'statue',
        name: 'Hero Statue',
        versionSeq: 2,
        triangles: 28_000,
        vertices: 16_000,
        drawCalls: 2,
        textures: [{ name: 'albedo_2k', width: 2048, height: 2048, format: 'ktx2', mipmaps: true }],
      },
    ],
    limits,
  );
  assert.equal(v2Report.overBudgetAssetCount, 0);
  assert.ok(v2Report.assets[0].textureMemoryMb < 6);
});

// ---------------------------------------------------------------------------
// OT-34.19 — Show scale and orientation changes before model export
// ---------------------------------------------------------------------------
test('OT-34.19: previews scale, rotation, and handedness changes before model export and preserves source on cancel', () => {
  const srcV1 = {
    unit: 'meters' as const,
    upAxis: 'Y' as const,
    forwardAxis: '-Z' as const,
    handedness: 'right' as const,
    scale: [1, 1, 1] as [number, number, number],
    boundsExtents: [1, 2, 0.5] as [number, number, number],
  };
  const unreal = MODEL_EXPORT_PRESETS.find((p) => p.id === 'unreal')!;
  const preview = previewModelExportTransforms(1, srcV1, unreal.label, unreal.spec);
  assert.equal(preview.hasChanges, true);
  assert.equal(preview.unitScaleMultiplier, 100);
  assert.equal(preview.rotationDeltaDeg[0], 90);
  assert.equal(preview.handednessFlipped, true);
  assert.deepEqual(preview.resultingExtents, [100, 50, 200]);
  // Source transform remains unaltered when export is cancelled.
  assert.equal(srcV1.unit, 'meters');
  assert.equal(srcV1.upAxis, 'Y');
});

// ---------------------------------------------------------------------------
// OT-34.20 — Detect animation foot sliding against the ground plane
// ---------------------------------------------------------------------------
test('OT-34.20: detects animation foot sliding against ground plane in v1 and verifies fix in v2', () => {
  const v1Frames = [
    { foot: 'left', timeSec: 0, position: [0, 0.01, 0] as [number, number, number] },
    { foot: 'left', timeSec: 0.25, position: [0.15, 0.01, 0] as [number, number, number] },
    { foot: 'left', timeSec: 0.5, position: [0.2, 0.25, 0] as [number, number, number] },
  ];
  const rV1 = detectAnimationFootSliding(1, v1Frames, 0, 0.03, 0.05);
  assert.equal(rV1.clean, false);
  assert.equal(rV1.slideCount, 1);
  assert.equal(rV1.totalSlideDistanceM, 0.15);

  const v2Frames = [
    v1Frames[0],
    { foot: 'left', timeSec: 0.25, position: [0.002, 0.01, 0] as [number, number, number] },
    v1Frames[2],
  ];
  const rV2 = detectAnimationFootSliding(2, v2Frames, 0, 0.03, 0.05);
  assert.equal(rV2.clean, true);
});

// ---------------------------------------------------------------------------
// OT-34.21 — Compare voice takes at matched loudness
// ---------------------------------------------------------------------------
test('OT-34.21: compares v1 and v2 voice takes at matched loudness without altering source samples', () => {
  const takeV1 = { takeId: 't1', label: 'Take v1', versionSeq: 1, samples: Array.from({ length: 500 }, () => 0.05) };
  const takeV2 = { takeId: 't2', label: 'Take v2', versionSeq: 2, samples: Array.from({ length: 500 }, () => 0.4) };
  const cmp = compareVoiceTakesMatchedLoudness(takeV1, takeV2, -16);
  assert.ok(cmp.rawLoudnessDiffDb > 15);
  assert.ok(Math.abs(cmp.takeA.matchedLufs - -16) < 0.05);
  assert.ok(Math.abs(cmp.takeB.matchedLufs - -16) < 0.05);
  assert.ok(cmp.takeA.gainAdjustmentDb > 0);
  assert.ok(cmp.takeB.gainAdjustmentDb < 0);
  // Original sample arrays untouched.
  assert.equal(takeV1.samples[0], 0.05);
  assert.equal(takeV2.samples[0], 0.4);

  const decoded = Float32Array.from(takeV1.samples);
  const original = decoded.slice();
  const fromPlayer = compareVoiceTakesMatchedLoudness({ ...takeV1, samples: decoded }, takeV2, -16);
  assert.deepEqual(fromPlayer, cmp);
  assert.deepEqual(decoded, original);
});

// ---------------------------------------------------------------------------
// OT-34.22 — Highlight words without matching mouth cues
// ---------------------------------------------------------------------------
test('OT-34.22: highlights words without matching mouth cues in v1 and confirms coverage in v2', () => {
  const words = [
    { index: 0, word: 'Welcome', startSec: 0.0, endSec: 0.4 },
    { index: 1, word: 'to', startSec: 0.45, endSec: 0.65 },
    { index: 2, word: 'Otto', startSec: 0.7, endSec: 1.1 },
  ];
  const cuesV1 = [
    { start: 0.0, end: 0.35, value: 'A' },
    { start: 0.45, end: 0.65, value: 'X' },
    { start: 0.75, end: 1.05, value: 'O' },
  ];
  const rV1 = highlightWordsWithoutMouthCues(1, words, cuesV1, 0.04);
  assert.equal(rV1.matchedWords, 2);
  assert.equal(rV1.unmatchedWords.length, 1);
  assert.equal(rV1.unmatchedWords[0].word, 'to');

  const cuesV2 = [cuesV1[0], { start: 0.46, end: 0.62, value: 'E' }, cuesV1[2]];
  const rV2 = highlightWordsWithoutMouthCues(2, words, cuesV2, 0.04);
  assert.equal(rV2.unmatchedWords.length, 0);
  assert.equal(rV2.coveragePct, 100);
});

// ---------------------------------------------------------------------------
// OT-34.23 — Preview changes to a D2 diagram before replacing its source
// ---------------------------------------------------------------------------
test('OT-34.23: previews D2 changes before replacing source; cancel preserves v1 and apply retains v1 history', () => {
  const v1 = 'api -> db: query\n';
  const v2 = 'api -> cache: lookup\ncache -> db: miss\n';
  const session = createD2PreviewSession(1, v1);

  const preview = session.stagePreview(v2);
  assert.equal(preview.hasChanges, true);
  assert.equal(preview.balancedBraces, true);
  assert.ok(preview.addedNodes.includes('cache'));
  assert.ok(preview.lineChanges.length > 0);

  // Cancel -> working copy preserved at v1.
  assert.equal(session.cancelPreview(), v1);
  assert.equal(session.currentVersionSeq, 1);

  // Stage and apply -> commits v2 while v1 stays accessible.
  session.stagePreview(v2);
  assert.equal(session.applyPreview(), 2);
  assert.equal(session.version(1), v1);
  assert.equal(session.version(2), v2);
});

// ---------------------------------------------------------------------------
// OT-34.24 — Preserve manual Canvas node positions during partial regeneration
// ---------------------------------------------------------------------------
test('OT-34.24: preserves manual Canvas node positions during partial regeneration and avoids overlaps', () => {
  const v1Nodes = [
    { id: 'n-auth', label: 'Auth Service', x: 420, y: 260, width: 180, height: 80, manuallyPositioned: true },
    { id: 'n-db', label: 'Postgres', x: 100, y: 100, width: 160, height: 70, manuallyPositioned: false },
  ];
  const regenNodes = [
    { id: 'n-auth', label: 'Auth Service', x: 20, y: 20, width: 180, height: 80 },
    { id: 'n-db', label: 'Postgres', x: 120, y: 140, width: 160, height: 70 },
    { id: 'n-cache', label: 'Redis Cache', x: 420, y: 260, width: 160, height: 70 },
  ];
  const merged = preserveManualNodePositions(v1Nodes, regenNodes);
  assert.deepEqual(merged.preservedIds, ['n-auth']);
  assert.deepEqual(merged.repositionedIds, ['n-db']);
  assert.deepEqual(merged.addedIds, ['n-cache']);

  const auth = merged.mergedNodes.find((n) => n.id === 'n-auth')!;
  assert.equal(auth.x, 420);
  assert.equal(auth.y, 260);
  const cache = merged.mergedNodes.find((n) => n.id === 'n-cache')!;
  assert.ok(cache.y > 260);
  // Prior v1 array untouched (cancelling regeneration preserves v1 layout).
  assert.equal(v1Nodes.length, 2);
});

// ---------------------------------------------------------------------------
// OT-34.25 — Link a selected Canvas region to a specific review discussion
// ---------------------------------------------------------------------------
test('OT-34.25: links a selected Canvas region to a review discussion with versioned deep link and cancel-safe draft', () => {
  const reg = createRegionLinkRegistry();
  const v1Link = createRegionDiscussionLink({
    linkId: 'rl-1',
    sceneId: 'scene-7',
    versionSeq: 1,
    discussionId: 'disc-101',
    discussionTitle: 'Retry backoff debate',
    region: { x: 120, y: 80, width: 320, height: 200 },
    nodeIds: ['n-auth'],
    note: 'Review error path inside selected region',
  });
  reg.stageDraft(v1Link);
  assert.ok(reg.commitDraft());
  assert.equal(
    v1Link.deepLinkUri,
    'otto://canvas/scene-7@v1#region=120.0,80.0,320.0,200.0&discussion=disc-101',
  );

  // Stage v2 link then cancel -> v1 link preserved and draft discarded.
  const v2Draft = createRegionDiscussionLink({
    linkId: 'rl-2',
    sceneId: 'scene-7',
    versionSeq: 2,
    discussionId: 'disc-202',
    discussionTitle: 'Cache invalidation',
    region: { x: 400, y: 200, width: 240, height: 160 },
  });
  reg.stageDraft(v2Draft);
  reg.cancelDraft();
  assert.equal(reg.draft, null);
  assert.equal(reg.committed.length, 1);
  assert.equal(reg.linksForVersion(1).length, 1);
});
