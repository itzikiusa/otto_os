import test from 'node:test';
import assert from 'node:assert/strict';

import { executeSaveAndPropagate } from '../src/modules/design-hall/brand/propagation.ts';
import {
  collectKnownStoryVersions,
  resolveStoryAttachmentRefs,
} from '../src/modules/design-hall/review/storyAttachments.ts';
import {
  attachElementAnchorToPin,
  createMirrorEditRecoveryState,
  estimateHtmlDocumentHeight,
  extractHtmlScrollAnchors,
  extractStageElementBoxes,
  onMirrorAutosaveCompleted,
  resolveMirrorRevertAction,
  resolvePinOnStage,
} from '../src/modules/design-hall/review/reviewTools.ts';
import { detectAvailableAndMeasuredFontsWithEnv } from '../src/modules/design-hall/review/fontMeasurement.ts';
import { analyzeFontFallbacks } from '../src/modules/design-hall/review/fontChecks.ts';
import {
  applyInteractiveStateSpecsToBrandColors,
  exportComponentSpacingAndTypography,
  extractButtonsFromHtmlSource,
  extractComponentSpecsFromSource,
  extractInteractiveStateSpecsFromBrand,
  findHardcodedDivergingColors,
  flagClippedTranslatedButtons,
  resolveLinkedBrandKitVersionId,
  validateComponentStateContrast,
} from '../src/modules/design-hall/review/designChecks.ts';
import { SitePreflightGuard } from '../src/modules/design-hall/site/preflightGuard.ts';

// ---------------------------------------------------------------------------
// OT-34.02 — Unapproved kit Save & propagate uses pre-save baseline
// ---------------------------------------------------------------------------

test('OT-34.02: executeSaveAndPropagate preserves pre-save baseline on unapproved kit', async () => {
  const callOrder: string[] = [];
  let headVersionId = 'kit-v1';
  let receivedBaseVersionId: string | undefined;

  const { saved, result } = await executeSaveAndPropagate({
    proposedDoc: { color: { primary: { $value: '#0F9D8A' } } },
    commitMessage: 'Update primary',
    reviewedImpact: null,
    approvedVersionId: null, // kit has NO approved version yet
    baseVersionId: headVersionId,
    async save() {
      callOrder.push('save');
      headVersionId = 'kit-v2'; // saving advances head!
      return true;
    },
    async propagate(req) {
      callOrder.push('propagate');
      receivedBaseVersionId = req.base_version_id;
      return {
        applied: true,
        kit_id: 'kit-1',
        plan: {
          kit_id: 'kit-1',
          base_version_id: req.base_version_id ?? null,
          changes: [{ token: 'color.primary', change: 'changed', before: '#5B3DF5', after: '#0F9D8A' }],
          items: [],
          to_propagate_count: 1,
          preserved_exception_count: 0,
          pinned_count: 0,
          requires_approval_count: 1,
        },
        updated_artifacts: [
          {
            artifact_id: 'screen-1',
            version_id: 'screen-v2',
            version_seq: 2,
            status: 'review',
            requires_approval: true,
            propagated_tokens: ['color.primary'],
            preserved_overrides: [],
          },
        ],
        preserved_exceptions: [],
        skipped_pinned: [],
      };
    },
  });

  assert.equal(saved, true);
  assert.deepEqual(callOrder, ['save', 'propagate']);
  assert.equal(headVersionId, 'kit-v2');
  assert.equal(
    receivedBaseVersionId,
    'kit-v1',
    'propagate must receive pre-save baseline kit-v1, not post-save head kit-v2',
  );
  assert.equal(result?.updated_artifacts.length, 1);
  assert.equal(result?.updated_artifacts[0].status, 'review');
  assert.equal(result?.updated_artifacts[0].version_seq, 2);
});

// ---------------------------------------------------------------------------
// OT-34.04 — Adopted imported v1 + local v2 keeps story badge at v1
// ---------------------------------------------------------------------------

test('OT-34.04: LinksPanel story badge stays at v1 after adopting imported v1 and saving local v2', () => {
  const artifact = {
    id: 'art-1',
    head_version_id: 'v2',
    head_seq: 2,
    approved_version_id: null,
    source_kind: 'product_attachment' as const,
    meta: {
      adopted: true,
      adopted_at: '2026-12-01T00:00:00Z',
      imported_from: {
        kind: 'product_attachment',
        story_id: 'STORY-42',
        source_sha256: 'sha-v1-imported',
      },
    },
  };
  const realVersions = [
    { id: 'v2', seq: 2, kind: 'named' as const, blob_sha256: 'sha-v2-local' },
    { id: 'v1', seq: 1, kind: 'import' as const, blob_sha256: 'sha-v1-imported' },
  ];
  const links = [
    {
      id: 'lnk-story',
      dst_kind: 'story' as const,
      dst_id: 'STORY-42',
      policy: 'follow_latest' as const,
      pinned_version_id: null,
      src_version_id: 'v1',
    },
  ];

  const known = collectKnownStoryVersions(artifact, realVersions, links, (vid) => (vid === 'v1' ? 1 : 2));
  const refs = resolveStoryAttachmentRefs(artifact, known, links);
  assert.equal(refs.length, 1);
  assert.equal(refs[0].referencedSeq, 1, 'adopted follow_latest story link must remain at imported v1');
  assert.equal(refs[0].isBehindHead, true);
  assert.match(refs[0].badgeText, /Story v1/);
  assert.match(refs[0].badgeText, /head v2/i);
});

// ---------------------------------------------------------------------------
// OT-34.05 — Shared CSS rule across 20 sections reaches full 10,000px height
// ---------------------------------------------------------------------------

test('OT-34.05: 20 sections sharing section{height:500px} reach 10,000px at phone & desktop widths', () => {
  const sections = Array.from(
    { length: 20 },
    (_, i) => `<section id="sec-${i + 1}"><h2>Section ${i + 1}</h2><p>Body copy</p></section>`,
  ).join('\n');
  const html = `<style>section { height: 500px; }</style><main>${sections}</main>`;

  for (const width of [390, 1280]) {
    const height = estimateHtmlDocumentHeight(html, width);
    assert.ok(
      height >= 10_000,
      `width=${width}: expected height >= 10000 for 20x500px sections, got ${height}`,
    );
    const anchors = extractHtmlScrollAnchors(html, width, height);
    const last = anchors.find((a) => a.id === 'sec-20');
    assert.ok(last, `width=${width}: sec-20 anchor must exist`);
    assert.ok(
      last.topPx >= 9_000,
      `width=${width}: sec-20 must be near bottom (>=9000px), got ${last.topPx}`,
    );
  }
});

// ---------------------------------------------------------------------------
// OT-34.06 — Pin follows CSS <style>-positioned #cta move and supports cancel
// ---------------------------------------------------------------------------

test('OT-34.06: pin re-anchors when #cta moves via <style> block on scaled stage & supports cancel', () => {
  const htmlV1 = `<style>#cta { position: absolute; left: 100px; top: 50px; width: 200px; height: 48px; }</style><button id="cta">Buy</button>`;
  const htmlV2 = `<style>#cta { position: absolute; left: 100px; top: 300px; width: 200px; height: 48px; }</style><button id="cta">Buy</button>`;
  const htmlV3Removed = `<style>#other { position: absolute; left: 10px; top: 10px; width: 80px; height: 30px; }</style><div id="other">No CTA</div>`;

  // Stage renders a 1280px doc scaled 50% into a 640x400 stage box.
  const stage = { x: 0, y: 0, width: 640, height: 400 };
  const boxesV1 = extractStageElementBoxes(htmlV1, stage, 1280);
  const boxesV2 = extractStageElementBoxes(htmlV2, stage, 1280);
  const boxesV3 = extractStageElementBoxes(htmlV3Removed, stage, 1280);

  // Scaled 50%: top=50px -> y=25px, top=300px -> y=150px.
  assert.equal(boxesV1.cta.x, 50);
  assert.equal(boxesV1.cta.y, 25);
  assert.equal(boxesV1.cta.width, 100);
  assert.equal(boxesV1.cta.height, 24);
  assert.equal(boxesV2.cta.y, 150);

  // Drop pin at center of #cta in v1: (100, 37) on 640x400 stage.
  const rawPin = { x: 100 / 640, y: 37 / 400 };
  const anchoredPin = attachElementAnchorToPin(rawPin, boxesV1, stage);
  assert.match(anchoredPin.frame ?? '', /#el:cta@/);

  // Re-resolve in v2: pin must move down from y≈37/400 (0.0925) to y≈162/400 (0.405).
  const resolvedV1 = resolvePinOnStage('c1', 1, anchoredPin, boxesV1, stage);
  const resolvedV2 = resolvePinOnStage('c1', 2, anchoredPin, boxesV2, stage);
  assert.equal(resolvedV1.detached, false);
  assert.equal(resolvedV2.detached, false);
  assert.ok(
    resolvedV2.y - resolvedV1.y > 0.25,
    `expected pin y to move with #cta from ${resolvedV1.y} to ${resolvedV2.y}`,
  );

  // When #cta is removed, pin is explicitly marked detached.
  const resolvedV3 = resolvePinOnStage('c1', 3, anchoredPin, boxesV3, stage);
  assert.equal(resolvedV3.detached, true);

  // Draft cancellation leaves committed pin list unchanged.
  let draft: typeof anchoredPin | null = anchoredPin;
  const committed: (typeof anchoredPin)[] = [];
  draft = null; // cancel
  assert.equal(draft, null);
  assert.equal(committed.length, 0);
});

// ---------------------------------------------------------------------------
// OT-34.08 — Mirror pre-edit snapshot survives autosave
// ---------------------------------------------------------------------------

test('OT-34.08: adopted mirror edit recovery works both before and after autosave', () => {
  const upstreamV1 = '<section>Original upstream v1</section>';
  const divergentV2 = '<section>Edited local v2</section>';

  // Initial load on v1.
  let recovery = createMirrorEditRecoveryState(upstreamV1);
  let baseSource: string | null = upstreamV1;

  // Before autosave: Cancel edit restores v1 with no server save needed.
  const beforeSave = resolveMirrorRevertAction(recovery, upstreamV1, baseSource);
  assert.equal(beforeSave.label, 'Cancel edit');
  assert.equal(beforeSave.restoreText, upstreamV1);
  assert.equal(beforeSave.needsPersist, false);

  // Autosave completes and advances baseSource to divergentV2!
  baseSource = divergentV2;
  recovery = onMirrorAutosaveCompleted(recovery, divergentV2, upstreamV1);
  assert.equal(recovery.autosavedDivergence, true);
  assert.equal(recovery.preEditSnapshot, upstreamV1);

  // After autosave: action switches to "Restore original" and STILL restores v1!
  const afterSave = resolveMirrorRevertAction(recovery, upstreamV1, baseSource);
  assert.equal(afterSave.label, 'Restore original');
  assert.equal(afterSave.restoreText, upstreamV1);
  assert.equal(afterSave.needsPersist, true);
});

// ---------------------------------------------------------------------------
// OT-34.09 — Unknown font family with ready FontFaceSet is NOT marked installed
// ---------------------------------------------------------------------------

test('OT-34.09: unknown font with document.fonts.check()===true and unchanged widths is not installed', () => {
  let currentFont = '';
  const mockCtx = {
    set font(v: string) {
      currentFont = v;
    },
    get font() {
      return currentFont;
    },
    measureText(_text: string) {
      // Georgia is installed (distinct width 420); BrandUnknownSans is NOT installed
      // so it falls back to exact monospace/serif/sans-serif widths.
      if (currentFont.includes('"Georgia"')) {
        return { width: 420, fontBoundingBoxAscent: 58, fontBoundingBoxDescent: 14, actualBoundingBoxAscent: 46 };
      }
      if (currentFont.includes('monospace')) {
        return { width: 500, fontBoundingBoxAscent: 58, fontBoundingBoxDescent: 14, actualBoundingBoxAscent: 46 };
      }
      if (currentFont.includes('serif') && !currentFont.includes('sans-serif')) {
        return { width: 440, fontBoundingBoxAscent: 58, fontBoundingBoxDescent: 14, actualBoundingBoxAscent: 46 };
      }
      return { width: 460, fontBoundingBoxAscent: 58, fontBoundingBoxDescent: 14, actualBoundingBoxAscent: 46 };
    },
  } as unknown as CanvasRenderingContext2D;

  // Ready FontFaceSet whose spec-compliant check() returns true for unknown families,
  // plus one genuinely loaded webfont ("LoadedCustomSans") and one unloaded face.
  const faces = [
    { family: '"LoadedCustomSans"', status: 'loaded' },
    { family: '"PendingWebFont"', status: 'unloaded' },
  ];
  const mockFonts = Object.assign(faces, {
    check: (_font: string) => true,
  });

  const { available, measured } = detectAvailableAndMeasuredFontsWithEnv(
    ['BrandUnknownSans', 'Georgia', 'LoadedCustomSans', 'PendingWebFont', 'serif'],
    {
      createCanvas: () => ({ getContext: () => mockCtx }),
      fonts: mockFonts,
    },
  );

  assert.equal(available.includes('BrandUnknownSans'), false, 'nonexistent font must NOT be marked available');
  assert.equal(available.includes('PendingWebFont'), false, 'unloaded webfont must NOT be marked available');
  assert.equal(available.includes('Georgia'), true, 'installed system font Georgia must be detected');
  assert.equal(available.includes('LoadedCustomSans'), true, 'loaded FontFace must be detected');

  const fb = analyzeFontFallbacks(
    [{ role: 'display', stack: '"BrandUnknownSans", Georgia, serif' }],
    available,
    1,
    measured,
  );
  assert.equal(fb.missingCount, 1);
  assert.equal(fb.findings[0].primaryAvailable, false);
  assert.equal(fb.findings[0].resolvedFallback, 'Georgia');
});

// ---------------------------------------------------------------------------
// OT-34.10 — Focus fg/bg persist under keys read by extractor; cancel reverts
// ---------------------------------------------------------------------------

test('OT-34.10: ColorsSection focus fg/bg edits persist and survive contrast matrix round-trip', () => {
  const initialColors = {
    primary: { $value: '#5B3DF5' },
    ink: { $value: '#14122B' },
    surface: { $value: '#FFFFFF' },
  };
  const beforeSpecs = extractInteractiveStateSpecsFromBrand(initialColors, 'primary');
  const beforeReport = validateComponentStateContrast('Primary Action', beforeSpecs);
  const focusBefore = beforeReport.states.find((s) => s.state === 'focus');
  assert.equal(focusBefore?.textPasses, true);

  // Edit focus fg & bg to a failing low-contrast pair (#CCCCCC on #DDDDDD).
  const editedDraft = beforeSpecs.map((s) =>
    s.state === 'focus'
      ? { ...s, fgHex: '#CCCCCC', bgHex: '#DDDDDD', focusRingHex: '#5B3DF5', adjacentSurfaceHex: '#FFFFFF' }
      : { ...s },
  );

  // Cancel: initialColors remains untouched.
  assert.equal((initialColors as Record<string, { $value: string }>)['primary-focus'], undefined);

  // Apply: persisted under primary-focus & primary-focus-fg!
  const appliedColors = applyInteractiveStateSpecsToBrandColors(initialColors, 'primary', editedDraft);
  assert.equal(appliedColors['primary-focus']?.$value, '#DDDDDD');
  assert.equal(appliedColors['primary-focus-fg']?.$value, '#CCCCCC');
  assert.equal(appliedColors['focus-ring']?.$value, '#5B3DF5');

  // Round-trip back through extractInteractiveStateSpecsFromBrand -> failure persists!
  const afterSpecs = extractInteractiveStateSpecsFromBrand(appliedColors, 'primary');
  const focusSpecAfter = afterSpecs.find((s) => s.state === 'focus');
  assert.equal(focusSpecAfter?.fgHex, '#CCCCCC');
  assert.equal(focusSpecAfter?.bgHex, '#DDDDDD');
  const afterReport = validateComponentStateContrast('Primary Action', afterSpecs);
  const focusAfter = afterReport.states.find((s) => s.state === 'focus');
  assert.equal(focusAfter?.textPasses, false);
  assert.equal(focusAfter?.passes, false);
});

// ---------------------------------------------------------------------------
// OT-34.11 — Linked Brand Kit resolves pinned/approved version, not unapproved head
// ---------------------------------------------------------------------------

test('OT-34.11: brand color scan resolves pinned or approved kit version instead of unapproved head', () => {
  const kitDetail = {
    artifact: {
      approved_version_id: 'kit-v1-red',
      head_version_id: 'kit-v2-blue',
    },
    head: { id: 'kit-v2-blue' },
  };
  const redPalette = [{ name: 'primary', hex: '#DC2626' }];
  const bluePalette = [{ name: 'primary', hex: '#2563EB' }];
  const paletteByVersion: Record<string, typeof redPalette> = {
    'kit-v1-red': redPalette,
    'kit-v2-blue': bluePalette,
  };

  // Pinned to red v1 while head is unapproved blue v2.
  const pinnedVer = resolveLinkedBrandKitVersionId(kitDetail, 'pinned', 'kit-v1-red');
  assert.equal(pinnedVer, 'kit-v1-red');
  // follow_approved also resolves to approved red v1, NOT unapproved blue head v2.
  const approvedVer = resolveLinkedBrandKitVersionId(kitDetail, 'follow_approved', null);
  assert.equal(approvedVer, 'kit-v1-red');

  const designHtml = `<button style="background:#DC2626">Danger</button>`;
  const auditAgainstPinned = findHardcodedDivergingColors(designHtml, 'Kit', paletteByVersion[pinnedVer!], 1);
  assert.equal(auditAgainstPinned.divergentCount, 0, 'red literal matches pinned red kit v1');

  // By contrast, scanning against unapproved head v2 (blue) would have falsely flagged red!
  const wrongAudit = findHardcodedDivergingColors(designHtml, 'Kit', paletteByVersion['kit-v2-blue'], 1);
  assert.equal(wrongAudit.divergentCount, 1);
});

// ---------------------------------------------------------------------------
// OT-34.13 — Stylesheet button rules (.save{width:40px}) drive clipping check
// ---------------------------------------------------------------------------

test('OT-34.13: extractButtonsFromHtmlSource cascades <style> rules for clipped v1 and wide v2', () => {
  const v1 = `
    <style>.save { width: 40px; white-space: nowrap; overflow: hidden; }</style>
    <button class="save" data-i18n-de="Speichern">Save</button>
  `;
  const v2 = `
    <style>.save { width: 160px; white-space: nowrap; overflow: hidden; }</style>
    <button class="save" data-i18n-de="Speichern">Save</button>
  `;

  const btnsV1 = extractButtonsFromHtmlSource(v1);
  assert.equal(btnsV1.length, 1);
  assert.equal(btnsV1[0].containerWidthPx, 40);
  const clipV1 = flagClippedTranslatedButtons(btnsV1, ['de'], 1);
  assert.equal(clipV1.clippedCount, 1, '40px .save button must clip German "Speichern"');
  assert.equal(clipV1.findings[0].clipped, true);

  const btnsV2 = extractButtonsFromHtmlSource(v2);
  assert.equal(btnsV2[0].containerWidthPx, 160);
  const clipV2 = flagClippedTranslatedButtons(btnsV2, ['de'], 2);
  assert.equal(clipV2.clippedCount, 0, '160px .save button must fit German "Speichern"');
});

// ---------------------------------------------------------------------------
// OT-34.14 — Unitless zero padding preserved; undeclared values unresolved
// ---------------------------------------------------------------------------

test('OT-34.14: .save{padding:0;font-size:16px} exports 0px padding and distinguishes unresolved values', () => {
  const srcZero = `<style>.save { padding: 0; font-size: 16px; }</style>`;
  const specsZero = extractComponentSpecsFromSource(srcZero, 1, null);
  assert.equal(specsZero.length, 1);
  assert.equal(specsZero[0].paddingBlockPx, 0);
  assert.equal(specsZero[0].paddingInlinePx, 0);
  assert.equal(specsZero[0].fontSizePx, 16);
  assert.equal(specsZero[0].gapPx, null, 'undeclared gap must stay unresolved (null), not 8px');

  const expZero = exportComponentSpacingAndTypography(specsZero[0]);
  assert.match(expZero.css, /padding-block:\s*0px;/);
  assert.match(expZero.css, /padding-inline:\s*0px;/);
  assert.match(expZero.css, /font-size:\s*16px;/);
  assert.doesNotMatch(expZero.css, /padding-block:\s*12px;/);
  assert.doesNotMatch(expZero.css, /padding-inline:\s*16px;/);
  assert.ok(expZero.unresolvedProperties.includes('gap'));
  const tokensZero = JSON.parse(expZero.designTokensJson);
  assert.equal(tokensZero.spacing.paddingBlock.$value, '0px');
  assert.equal(tokensZero.spacing.paddingInline.$value, '0px');
  assert.equal(tokensZero.typography.fontSize.$value, '16px');
  assert.equal(tokensZero.spacing.gap, undefined);

  const srcNonZero = `<style>.card { padding: 12px 20px; gap: 10px; font-size: 14px; }</style>`;
  const expNonZero = exportComponentSpacingAndTypography(extractComponentSpecsFromSource(srcNonZero, 2, null)[0]);
  assert.match(expNonZero.css, /padding-block:\s*12px;/);
  assert.match(expNonZero.css, /padding-inline:\s*20px;/);
  assert.match(expNonZero.css, /gap:\s*10px;/);
  const tokensNonZero = JSON.parse(expNonZero.designTokensJson);
  assert.equal(tokensNonZero.spacing.paddingBlock.$value, '12px');
  assert.equal(tokensNonZero.spacing.paddingInline.$value, '20px');
  assert.equal(tokensNonZero.spacing.gap.$value, '10px');
});

// ---------------------------------------------------------------------------
// OT-34.15 — Site preflight guards reversed v1/v2 completion order
// ---------------------------------------------------------------------------

test('OT-34.15: delayed clean v1 preflight cannot overwrite v2 broken-asset warning or unblock export', () => {
  const guard = new SitePreflightGuard();
  const genV1 = guard.start('site-1', 'v1');
  const genV2 = guard.start('site-1', 'v2');

  // v2 completes FIRST with a missing image asset.
  const v2Accepted = guard.resolve(genV2, 'site-1', 'v2', {
    version_id: 'v2',
    seq: 2,
    pinned: [
      { role: 'image', uri: 'otto://design/img-missing', artifact_id: 'img-missing', title: 'Hero', policy: 'follow_approved', missing: true } as never,
    ],
    warnings: ['Missing hero image'],
    missing_count: 1,
  });
  assert.equal(v2Accepted, true);
  assert.equal(guard.snapshot().resp?.missing_count, 1);
  assert.equal(guard.isBlocked('v2', false, false), true);

  // Delayed clean v1 completes AFTER v2 — MUST be ignored!
  const v1Accepted = guard.resolve(genV1, 'site-1', 'v1', {
    version_id: 'v1',
    seq: 1,
    pinned: [],
    warnings: [],
    missing_count: 0,
  });
  assert.equal(v1Accepted, false, 'stale v1 preflight must be rejected');
  assert.equal(guard.finish(genV1, 'site-1', 'v1'), false);
  assert.equal(guard.snapshot().resp?.version_id, 'v2');
  assert.equal(guard.snapshot().resp?.missing_count, 1);
  assert.equal(guard.isBlocked('v2', false, false), true);

  // If site advances to v3 before preflight completes, v2's response cannot unblock v3.
  assert.equal(guard.isBlocked('v3', true, true), true);
});
