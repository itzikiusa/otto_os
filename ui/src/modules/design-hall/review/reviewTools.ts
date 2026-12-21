// Design Hall pure review, versioning, responsive sync, element-anchored pins,
// approval readiness, mirror divergence, and consistent-content comparison
// engines (OT-34.04, OT-34.05, OT-34.06, OT-34.07, OT-34.08, OT-34.12).
// Zero DOM / network dependencies — directly unit-tested in ui/unit/p5Design.test.ts.

import type { DesignArtifact, DesignCommentPin } from '../../../lib/api/types';

export * from './storyAttachments.ts';
export * from './approvalReadiness.ts';
export * from './htmlLayoutExtract.ts';

// ---------------------------------------------------------------------------
// OT-34.05 — Compare responsive variants at synchronized scroll positions
// ---------------------------------------------------------------------------

export interface ResponsiveBreakpoint {
  id: 'full' | 'desktop' | 'tablet' | 'phone';
  label: string;
  widthPx: number | null;
}

export const RESPONSIVE_BREAKPOINTS: readonly ResponsiveBreakpoint[] = [
  { id: 'full', label: 'Full', widthPx: null },
  { id: 'desktop', label: 'Desktop 1280', widthPx: 1280 },
  { id: 'tablet', label: 'Tablet 768', widthPx: 768 },
  { id: 'phone', label: 'Phone 390', widthPx: 390 },
];

export interface ScrollSectionAnchor {
  id: string;
  topPx: number;
  heightPx: number;
}

export interface ResponsiveScrollPane {
  label: string;
  versionSeq: number;
  viewportWidth: number;
  viewportHeight: number;
  contentHeight: number;
  anchors?: readonly ScrollSectionAnchor[];
}

export interface SynchronizedScrollPosition {
  sourceScrollTop: number;
  targetScrollTop: number;
  normalizedRatio: number;
  matchedAnchorId: string | null;
  mode: 'anchor' | 'proportional';
}

export function syncResponsiveScroll(
  source: ResponsiveScrollPane,
  target: ResponsiveScrollPane,
  sourceScrollTop: number,
): SynchronizedScrollPosition {
  const srcMax = Math.max(0, source.contentHeight - source.viewportHeight);
  const dstMax = Math.max(0, target.contentHeight - target.viewportHeight);
  const clampedSrc = Math.min(srcMax, Math.max(0, Number.isFinite(sourceScrollTop) ? sourceScrollTop : 0));
  const ratio = srcMax > 0 ? Math.min(1, Math.max(0, clampedSrc / srcMax)) : 0;

  const srcAnchors = source.anchors ?? [];
  const dstAnchors = target.anchors ?? [];
  if (srcAnchors.length > 0 && dstAnchors.length > 0) {
    const dstMap = new Map(dstAnchors.map((a) => [a.id, a]));
    const paired = srcAnchors
      .filter((a) => dstMap.has(a.id))
      .map((a) => ({ sa: a, ta: dstMap.get(a.id)! }))
      .sort((a, b) => a.sa.topPx - b.sa.topPx);

    for (const { sa, ta } of paired) {
      const saH = Math.max(1, sa.heightPx);
      const taH = Math.max(1, ta.heightPx);
      if (clampedSrc >= sa.topPx && clampedSrc <= sa.topPx + saH) {
        const localT = Math.min(1, Math.max(0, (clampedSrc - sa.topPx) / saH));
        const mapped = Math.min(dstMax, Math.max(0, ta.topPx + localT * taH));
        return {
          sourceScrollTop: round2(clampedSrc),
          targetScrollTop: round2(mapped),
          normalizedRatio: round4(ratio),
          matchedAnchorId: sa.id,
          mode: 'anchor',
        };
      }
    }
  }

  return {
    sourceScrollTop: round2(clampedSrc),
    targetScrollTop: round2(Math.min(dstMax, Math.max(0, ratio * dstMax))),
    normalizedRatio: round4(ratio),
    matchedAnchorId: null,
    mode: 'proportional',
  };
}

// ---------------------------------------------------------------------------
// OT-34.06 — Keep annotation pins anchored after an element moves
// ---------------------------------------------------------------------------

export interface ElementLayoutBox {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ElementAnchoredPin {
  commentId: string;
  versionSeq: number;
  stageX: number;
  stageY: number;
  elementId: string | null;
  localU: number;
  localV: number;
  detached: boolean;
}

export function encodePinAnchorFrame(
  baseFrame: string | null | undefined,
  elementId: string,
  localU: number,
  localV: number,
): string {
  const prefix = baseFrame ?? '';
  const u = round4(clamp01(localU)).toFixed(4);
  const v = round4(clamp01(localV)).toFixed(4);
  return `${prefix}#el:${elementId}@${u},${v}`;
}

export function decodePinAnchorFrame(
  frame: string | null | undefined,
): { baseFrame: string | null; elementId: string; localU: number; localV: number } | null {
  if (!frame) return null;
  const idx = frame.indexOf('#el:');
  if (idx < 0) return null;
  const prefix = frame.slice(0, idx);
  const rest = frame.slice(idx + 4);
  const at = rest.lastIndexOf('@');
  if (at <= 0) return null;
  const elementId = rest.slice(0, at);
  const coords = rest.slice(at + 1).split(',');
  if (coords.length !== 2) return null;
  const u = Number(coords[0]);
  const v = Number(coords[1]);
  if (!Number.isFinite(u) || !Number.isFinite(v)) return null;
  return {
    baseFrame: prefix.length > 0 ? prefix : null,
    elementId,
    localU: clamp01(u),
    localV: clamp01(v),
  };
}

export function anchorPinToElement(
  commentId: string,
  versionSeq: number,
  pin: DesignCommentPin,
  elementId: string,
  elementBox: ElementLayoutBox,
  stage: ElementLayoutBox,
): ElementAnchoredPin {
  const px = clamp01(pin.x) * stage.width + stage.x;
  const py = clamp01(pin.y) * stage.height + stage.y;
  const localU = elementBox.width > 0 ? clamp01((px - elementBox.x) / elementBox.width) : 0.5;
  const localV = elementBox.height > 0 ? clamp01((py - elementBox.y) / elementBox.height) : 0.5;
  return {
    commentId,
    versionSeq,
    stageX: round4(clamp01(pin.x)),
    stageY: round4(clamp01(pin.y)),
    elementId,
    localU: round4(localU),
    localV: round4(localV),
    detached: false,
  };
}

export function reanchorPinsAfterMove(
  pins: readonly ElementAnchoredPin[],
  afterBoxes: Record<string, ElementLayoutBox>,
  stage: ElementLayoutBox,
): ElementAnchoredPin[] {
  return pins.map((pin) => {
    if (!pin.elementId) return { ...pin };
    const nextBox = afterBoxes[pin.elementId];
    if (!nextBox) return { ...pin, detached: true };
    const absX = nextBox.x + clamp01(pin.localU) * nextBox.width;
    const absY = nextBox.y + clamp01(pin.localV) * nextBox.height;
    const stageX = stage.width > 0 ? clamp01((absX - stage.x) / stage.width) : pin.stageX;
    const stageY = stage.height > 0 ? clamp01((absY - stage.y) / stage.height) : pin.stageY;
    return {
      ...pin,
      stageX: round4(stageX),
      stageY: round4(stageY),
      detached: false,
    };
  });
}

/** Find the smallest element box containing a stage pin `(x, y)` (normalized 0..1)
 *  and return an anchored `DesignCommentPin` whose `frame` encodes `#el:<id>@<u>,<v>`. */
export function attachElementAnchorToPin(
  pin: DesignCommentPin,
  elementBoxes: Record<string, ElementLayoutBox>,
  stage: ElementLayoutBox,
): DesignCommentPin {
  if (stage.width <= 0 || stage.height <= 0) return pin;
  const px = clamp01(pin.x) * stage.width + stage.x;
  const py = clamp01(pin.y) * stage.height + stage.y;
  let bestId: string | null = null;
  let bestArea = Infinity;
  let bestBox: ElementLayoutBox | null = null;
  for (const [id, b] of Object.entries(elementBoxes)) {
    if (b.width <= 0 || b.height <= 0) continue;
    if (px >= b.x && px <= b.x + b.width && py >= b.y && py <= b.y + b.height) {
      const area = b.width * b.height;
      if (area < bestArea) {
        bestArea = area;
        bestId = id;
        bestBox = b;
      }
    }
  }
  if (!bestId || !bestBox) return pin;
  const anchored = anchorPinToElement('draft', 1, pin, bestId, bestBox, stage);
  return {
    ...pin,
    frame: encodePinAnchorFrame(pin.frame, bestId, anchored.localU, anchored.localV),
  };
}

/** Resolve a stored comment pin against the currently displayed version's element
 *  boxes, returning live stage coordinates and whether the anchored target was
 *  removed (`detached`). */
export function resolvePinOnStage(
  commentId: string,
  versionSeq: number,
  pin: DesignCommentPin,
  elementBoxes: Record<string, ElementLayoutBox>,
  stage: ElementLayoutBox,
): { x: number; y: number; elementId: string | null; detached: boolean } {
  const decoded = decodePinAnchorFrame(pin.frame);
  if (!decoded) {
    return { x: clamp01(pin.x), y: clamp01(pin.y), elementId: null, detached: false };
  }
  const [resolved] = reanchorPinsAfterMove(
    [
      {
        commentId,
        versionSeq,
        stageX: clamp01(pin.x),
        stageY: clamp01(pin.y),
        elementId: decoded.elementId,
        localU: decoded.localU,
        localV: decoded.localV,
        detached: false,
      },
    ],
    elementBoxes,
    stage,
  );
  return {
    x: resolved.stageX,
    y: resolved.stageY,
    elementId: resolved.elementId,
    detached: resolved.detached,
  };
}

// ---------------------------------------------------------------------------
// OT-34.08 — Warn when editing a mirror diverges from its source
// ---------------------------------------------------------------------------

export interface MirrorDivergenceReport {
  artifactId: string;
  isMirror: boolean;
  isAdopted: boolean;
  sourceKind: string | null;
  divergesFromSource: boolean;
  changedLines: number;
  severity: 'none' | 'warning' | 'blocking';
  warning: string | null;
  recommendedAction: 'in_sync' | 'save_normally' | 'review_before_save' | 'adopt_or_cancel';
}

export function assessMirrorDivergence(
  artifact: Pick<DesignArtifact, 'id' | 'source_kind' | 'meta'>,
  workingContent: string,
  sourceContent: string,
): MirrorDivergenceReport {
  const isAdopted = artifact.meta?.adopted === true;
  const isMirror = Boolean(artifact.source_kind) && !isAdopted;
  const diverges = workingContent !== sourceContent;
  const changedLines = countChangedLines(sourceContent, workingContent);

  if (!artifact.source_kind) {
    return {
      artifactId: artifact.id,
      isMirror: false,
      isAdopted: false,
      sourceKind: null,
      divergesFromSource: diverges,
      changedLines,
      severity: 'none',
      warning: null,
      recommendedAction: 'save_normally',
    };
  }

  if (isMirror && diverges) {
    return {
      artifactId: artifact.id,
      isMirror: true,
      isAdopted: false,
      sourceKind: artifact.source_kind,
      divergesFromSource: true,
      changedLines,
      severity: 'blocking',
      warning: `This edit diverges from the mirrored ${artifact.source_kind} by ${changedLines} ${changedLines === 1 ? 'line' : 'lines'}. Cancel to stay in sync, or adopt it to edit here.`,
      recommendedAction: 'adopt_or_cancel',
    };
  }

  if (isAdopted && diverges) {
    return {
      artifactId: artifact.id,
      isMirror: false,
      isAdopted: true,
      sourceKind: artifact.source_kind,
      divergesFromSource: true,
      changedLines,
      severity: 'warning',
      warning: `Working copy diverges from upstream ${artifact.source_kind} by ${changedLines} ${changedLines === 1 ? 'line' : 'lines'}.`,
      recommendedAction: 'review_before_save',
    };
  }

  return {
    artifactId: artifact.id,
    isMirror,
    isAdopted,
    sourceKind: artifact.source_kind,
    divergesFromSource: false,
    changedLines: 0,
    severity: 'none',
    warning: null,
    recommendedAction: 'in_sync',
  };
}

/**
 * Tracks the pre-edit snapshot of a mirrored/adopted artifact across autosave
 * cycles so "Cancel edit" before autosave and "Restore original" after autosave
 * BOTH restore the actual pre-edit content instead of re-assigning the saved edit.
 */
export interface MirrorEditRecoveryState {
  preEditSnapshot: string | null;
  autosavedDivergence: boolean;
}

export function createMirrorEditRecoveryState(initialText: string | null): MirrorEditRecoveryState {
  return {
    preEditSnapshot: initialText,
    autosavedDivergence: false,
  };
}

export function onMirrorAutosaveCompleted(
  state: MirrorEditRecoveryState,
  savedText: string | null,
  upstreamSourceText: string | null,
): MirrorEditRecoveryState {
  if (savedText !== null && upstreamSourceText !== null && savedText !== upstreamSourceText) {
    return {
      preEditSnapshot: state.preEditSnapshot ?? upstreamSourceText,
      autosavedDivergence: true,
    };
  }
  return {
    preEditSnapshot: savedText,
    autosavedDivergence: false,
  };
}

export function resolveMirrorRevertAction(
  state: MirrorEditRecoveryState,
  upstreamSourceText: string | null,
  baseSourceText: string | null,
): { restoreText: string | null; label: string; needsPersist: boolean } {
  const restoreText = state.preEditSnapshot ?? upstreamSourceText ?? baseSourceText;
  if (state.autosavedDivergence) {
    return {
      restoreText,
      label: 'Restore original',
      needsPersist: restoreText !== null && restoreText !== baseSourceText,
    };
  }
  return {
    restoreText,
    label: 'Cancel edit',
    needsPersist: false,
  };
}

// ---------------------------------------------------------------------------
// OT-34.12 — Compare design variants using consistent sample content
// ---------------------------------------------------------------------------

export interface SampleContentPack {
  id: 'short' | 'realistic' | 'long';
  label: string;
  slots: Record<string, string>;
}

export const SAMPLE_CONTENT_PACKS: readonly SampleContentPack[] = [
  {
    id: 'short',
    label: 'Short',
    slots: {
      title: 'Design System',
      subtitle: 'Shared tokens everywhere.',
      cta_primary: 'Save',
      cta_secondary: 'Cancel',
      author: 'Alex',
      price: '$29',
      timestamp: 'Now',
    },
  },
  {
    id: 'realistic',
    label: 'Realistic',
    slots: {
      title: 'Launch faster with shared design tokens',
      subtitle: 'Keep brand colors, spacing, and components aligned across every studio.',
      cta_primary: 'Start review',
      cta_secondary: 'Compare versions',
      author: 'Alex Rivera',
      price: '$49 / month',
      timestamp: 'Updated 2 hours ago',
    },
  },
  {
    id: 'long',
    label: 'Long / Stress',
    slots: {
      title: 'Enterprise-grade multi-brand design system orchestration across every studio and platform',
      subtitle: 'Continuously validate typography metrics, WCAG interactive contrast ratios, localized layouts, and asset dependencies before shipping.',
      cta_primary: 'Review and approve changes',
      cta_secondary: 'Compare previous versions',
      author: 'Dr. Alexandra Montgomery-Rivera',
      price: '$1,249.00 / workspace / month',
      timestamp: 'Last updated 14 minutes ago by Release Automation',
    },
  },
];

export interface NormalizedVariantComparison {
  packId: SampleContentPack['id'];
  leftNormalized: string;
  rightNormalized: string;
  slotsAppliedLeft: string[];
  slotsAppliedRight: string[];
  structurallyIdenticalAfterNormalization: boolean;
  changedLinesAfterNormalization: number;
}

export function applySampleContentToSource(
  source: string,
  pack: SampleContentPack,
): { text: string; slotsApplied: string[] } {
  let out = source;
  const slotsApplied: string[] = [];
  for (const [slot, val] of Object.entries(pack.slots)) {
    let hit = false;
    const mustache = `{{${slot}}}`;
    if (out.includes(mustache)) {
      out = out.split(mustache).join(val);
      hit = true;
    }
    const attr = `data-slot="${slot}"`;
    if (out.includes(attr)) {
      out = replaceDataSlotInner(out, attr, val);
      hit = true;
    }
    if (hit) slotsApplied.push(slot);
  }
  return { text: out, slotsApplied };
}

export function compareVariantsWithSampleContent(
  leftSource: string,
  rightSource: string,
  pack: SampleContentPack,
): NormalizedVariantComparison {
  const left = applySampleContentToSource(leftSource, pack);
  const right = applySampleContentToSource(rightSource, pack);
  return {
    packId: pack.id,
    leftNormalized: left.text,
    rightNormalized: right.text,
    slotsAppliedLeft: left.slotsApplied,
    slotsAppliedRight: right.slotsApplied,
    structurallyIdenticalAfterNormalization: left.text === right.text,
    changedLinesAfterNormalization: countChangedLines(left.text, right.text),
  };
}

function replaceInnerTextPreservingTags(inner: string, replacement: string): string {
  if (!inner.includes('<')) return replacement;
  let out = '';
  let replaced = false;
  let i = 0;
  while (i < inner.length) {
    if (inner[i] === '<') {
      const gt = inner.indexOf('>', i);
      if (gt < 0) {
        out += inner.slice(i);
        break;
      }
      out += inner.slice(i, gt + 1);
      i = gt + 1;
    } else {
      const nextLt = inner.indexOf('<', i);
      const end = nextLt < 0 ? inner.length : nextLt;
      const seg = inner.slice(i, end);
      if (seg.trim().length > 0) {
        if (!replaced) {
          out += replacement;
          replaced = true;
        }
      } else {
        out += seg;
      }
      i = end;
    }
  }
  if (!replaced) out += replacement;
  return out;
}

function replaceDataSlotInner(html: string, attrMarker: string, replacement: string): string {
  let out = '';
  let cursor = 0;
  while (cursor < html.length) {
    const idx = html.indexOf(attrMarker, cursor);
    if (idx < 0) break;
    const openLt = html.lastIndexOf('<', idx);
    if (openLt < cursor) break;
    const gt = html.indexOf('>', idx);
    if (gt < 0) break;
    const contentStart = gt + 1;
    const tagHeader = html.slice(openLt + 1, gt);
    if (tagHeader.trimEnd().endsWith('/')) {
      out += html.slice(cursor, contentStart);
      cursor = contentStart;
      continue;
    }
    const tagName = tagHeader.trim().split(/[\s/]/)[0]?.toLowerCase() ?? '';
    if (!tagName) {
      out += html.slice(cursor, contentStart);
      cursor = contentStart;
      continue;
    }

    // Walk to the matching close tag `</tagName>` tracking nested same-tag depth.
    let depth = 1;
    let scan = contentStart;
    let closeStart = -1;
    while (scan < html.length) {
      const lt = html.indexOf('<', scan);
      if (lt < 0) break;
      const endGt = html.indexOf('>', lt);
      if (endGt < 0) break;
      const raw = html.slice(lt + 1, endGt).trim();
      if (raw.startsWith('/')) {
        const cname = raw.slice(1).trim().split(/\s/)[0]?.toLowerCase() ?? '';
        if (cname === tagName) {
          depth -= 1;
          if (depth === 0) {
            closeStart = lt;
            break;
          }
        }
      } else if (!raw.startsWith('!') && !raw.endsWith('/')) {
        const oname = raw.split(/[\s/]/)[0]?.toLowerCase() ?? '';
        if (oname === tagName) depth += 1;
      }
      scan = endGt + 1;
    }
    if (closeStart < 0) break;
    const inner = html.slice(contentStart, closeStart);
    out += html.slice(cursor, contentStart) + replaceInnerTextPreservingTags(inner, replacement);
    cursor = closeStart;
  }
  return out + html.slice(cursor);
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function clamp01(v: number): number {
  return Number.isFinite(v) ? Math.min(1, Math.max(0, v)) : 0;
}

function round2(v: number): number {
  return Math.round(v * 100) / 100;
}

function round4(v: number): number {
  return Math.round(v * 10_000) / 10_000;
}

function splitLogicalLines(text: string): string[] {
  if (!text) return [];
  const trimmed = text.endsWith('\n') ? text.slice(0, -1) : text;
  return trimmed.split('\n');
}

function countChangedLines(a: string, b: string): number {
  const la = splitLogicalLines(a);
  const lb = splitLogicalLines(b);
  const n = Math.max(la.length, lb.length);
  let changed = 0;
  for (let i = 0; i < n; i++) {
    if (la[i] !== lb[i]) changed += 1;
  }
  return changed;
}
