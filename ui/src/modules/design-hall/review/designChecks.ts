// Design Hall typography fallback preview, component interactive-state WCAG
// contrast validation, hardcoded brand-color divergence scanner, translated
// button clipping detection, component spacing/typography export, and offline
// preview missing-asset preflight (OT-34.09, OT-34.10, OT-34.11, OT-34.13,
// OT-34.14, OT-34.15).
// Pure TypeScript — zero DOM / network dependencies.

export {
  analyzeFontFallbacks,
  knownFontMetrics,
  type FontFallbackFinding,
  type FontFallbackReport,
  type FontMetrics,
} from './fontChecks.ts';

// ---------------------------------------------------------------------------
// OT-34.10 — Validate contrast for every interactive state in a component
// ---------------------------------------------------------------------------

export interface InteractiveStateSpec {
  state: 'default' | 'hover' | 'active' | 'focus' | 'disabled' | 'selected' | string;
  fgHex: string;
  bgHex: string;
  focusRingHex?: string | null;
  adjacentSurfaceHex?: string | null;
  largeText?: boolean;
}

export interface StateContrastResult {
  state: string;
  textRatio: number;
  textLevel: 'AAA' | 'AA' | 'AA-large' | 'fail';
  textRequired: number;
  textPasses: boolean;
  focusRingRatio: number | null;
  focusRingPasses: boolean | null;
  passes: boolean;
  issue: string | null;
}

export interface ComponentContrastReport {
  component: string;
  versionSeq: number | null;
  allStatesPass: boolean;
  failingStates: string[];
  states: StateContrastResult[];
}

export function normalizeHexColor(raw: string): string | null {
  const s = raw.trim();
  if (!s.startsWith('#')) return null;
  const h = s.slice(1);
  if (!/^[0-9a-fA-F]+$/.test(h)) return null;
  if (h.length === 3) {
    return `#${h
      .split('')
      .map((c) => c + c)
      .join('')
      .toUpperCase()}`;
  }
  if (h.length === 6 || h.length === 8) return `#${h.toUpperCase()}`;
  return null;
}

export function relativeLuminance(hex: string): number | null {
  const norm = normalizeHexColor(hex);
  if (!norm) return null;
  const rgb = [0, 2, 4].map((i) => {
    const c = parseInt(norm.slice(1 + i, 3 + i), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
}

export function wcagContrastRatio(a: string, b: string): number {
  const la = relativeLuminance(a);
  const lb = relativeLuminance(b);
  if (la == null || lb == null) return 1;
  const hi = Math.max(la, lb);
  const lo = Math.min(la, lb);
  return Math.round(((hi + 0.05) / (lo + 0.05)) * 100) / 100;
}

export function wcagLevel(ratio: number): 'AAA' | 'AA' | 'AA-large' | 'fail' {
  if (ratio >= 7) return 'AAA';
  if (ratio >= 4.5) return 'AA';
  if (ratio >= 3) return 'AA-large';
  return 'fail';
}

export function validateComponentStateContrast(
  component: string,
  specs: readonly InteractiveStateSpec[],
  versionSeq: number | null = null,
): ComponentContrastReport {
  const states: StateContrastResult[] = [];
  const failingStates: string[] = [];

  for (const spec of specs) {
    const isDisabled = spec.state.toLowerCase() === 'disabled';
    const textRequired = isDisabled || spec.largeText ? 3.0 : 4.5;
    const textRatio = wcagContrastRatio(spec.fgHex, spec.bgHex);
    const textLevel = wcagLevel(textRatio);
    const textPasses = textRatio >= textRequired;

    let focusRingRatio: number | null = null;
    let focusRingPasses: boolean | null = null;
    if (spec.focusRingHex && spec.adjacentSurfaceHex) {
      focusRingRatio = wcagContrastRatio(spec.focusRingHex, spec.adjacentSurfaceHex);
      focusRingPasses = focusRingRatio >= 3.0;
    }

    const passes = textPasses && (focusRingPasses ?? true);
    let issue: string | null = null;
    if (!textPasses) {
      issue = `${spec.state} text contrast ${textRatio.toFixed(2)}:1 is below ${textRequired.toFixed(1)}:1 (${spec.fgHex} on ${spec.bgHex})`;
    } else if (focusRingPasses === false) {
      issue = `${spec.state} focus ring contrast ${(focusRingRatio ?? 1).toFixed(2)}:1 is below 3.0:1`;
    }
    if (!passes) failingStates.push(spec.state);

    states.push({
      state: spec.state,
      textRatio,
      textLevel,
      textRequired,
      textPasses,
      focusRingRatio,
      focusRingPasses,
      passes,
      issue,
    });
  }

  return {
    component,
    versionSeq,
    allStatesPass: failingStates.length === 0,
    failingStates,
    states,
  };
}

// ---------------------------------------------------------------------------
// OT-34.11 — Find hardcoded colors diverging from the active brand kit
// ---------------------------------------------------------------------------

export interface BrandColorEntry {
  name: string;
  hex: string;
}

export interface HardcodedColorFinding {
  line: number;
  rawValue: string;
  normalizedHex: string;
  classification: 'exact_token_match' | 'near_token_match' | 'divergent';
  nearestToken: string | null;
  nearestTokenHex: string | null;
  rgbDistance: number | null;
  suggestedReplacement: string | null;
}

export interface HardcodedColorAudit {
  brandName: string;
  versionSeq: number | null;
  totalHardcoded: number;
  divergentCount: number;
  findings: HardcodedColorFinding[];
}

export function findHardcodedDivergingColors(
  source: string,
  brandName: string,
  brandColors: readonly BrandColorEntry[],
  versionSeq: number | null = null,
): HardcodedColorAudit {
  const normalizedKit = brandColors
    .map((c) => ({ name: c.name, hex: normalizeHexColor(c.hex) }))
    .filter((c): c is { name: string; hex: string } => c.hex !== null);

  const findings: HardcodedColorFinding[] = [];
  let divergentCount = 0;

  const lines = source.split('\n');
  for (let i = 0; i < lines.length; i++) {
    const matches = lines[i].matchAll(/#[0-9a-fA-F]{3,8}\b/g);
    for (const m of matches) {
      const raw = m[0];
      const len = raw.length - 1;
      if (len !== 3 && len !== 6 && len !== 8) continue;
      const norm = normalizeHexColor(raw);
      if (!norm) continue;

      let classification: HardcodedColorFinding['classification'] = 'divergent';
      let nearestToken: string | null = null;
      let nearestTokenHex: string | null = null;
      let rgbDistance: number | null = null;

      const rgbA = hexToRgb(norm);
      for (const tok of normalizedKit) {
        if (tok.hex === norm) {
          classification = 'exact_token_match';
          nearestToken = tok.name;
          nearestTokenHex = tok.hex;
          rgbDistance = 0;
          break;
        }
        const rgbB = hexToRgb(tok.hex);
        if (rgbA && rgbB) {
          const dist = Math.hypot(rgbA[0] - rgbB[0], rgbA[1] - rgbB[1], rgbA[2] - rgbB[2]);
          if (rgbDistance === null || dist < rgbDistance) {
            rgbDistance = round1(dist);
            nearestToken = tok.name;
            nearestTokenHex = tok.hex;
          }
        }
      }
      if (classification !== 'exact_token_match' && rgbDistance !== null && rgbDistance <= 28) {
        classification = 'near_token_match';
      }
      if (classification === 'divergent') divergentCount += 1;

      findings.push({
        line: i + 1,
        rawValue: raw,
        normalizedHex: norm,
        classification,
        nearestToken,
        nearestTokenHex,
        rgbDistance,
        suggestedReplacement: nearestToken ? `var(${'--brand-color-'}${nearestToken})` : null,
      });
    }
  }

  return {
    brandName,
    versionSeq,
    totalHardcoded: findings.length,
    divergentCount,
    findings,
  };
}

function hexToRgb(normHex: string): [number, number, number] | null {
  if (normHex.length < 7) return null;
  return [
    parseInt(normHex.slice(1, 3), 16),
    parseInt(normHex.slice(3, 5), 16),
    parseInt(normHex.slice(5, 7), 16),
  ];
}

// ---------------------------------------------------------------------------
// OT-34.13 — Flag layouts that clip translated button labels
// ---------------------------------------------------------------------------

export interface ButtonLayoutSpec {
  id: string;
  label: string;
  containerWidthPx: number;
  paddingInlinePx: number;
  iconWidthPx: number;
  fontSizePx: number;
  allowWrap?: boolean;
  translations?: Record<string, string>;
}

export interface LocaleButtonClipFinding {
  buttonId: string;
  locale: string;
  rtl: boolean;
  translatedLabel: string;
  estimatedTextWidthPx: number;
  availableWidthPx: number;
  overflowPx: number;
  clipped: boolean;
  recommendedMinWidthPx: number;
}

export interface ButtonClipReport {
  versionSeq: number | null;
  clippedCount: number;
  findings: LocaleButtonClipFinding[];
}

export const DEFAULT_QA_LOCALES: readonly string[] = ['en', 'de', 'fr', 'fi', 'ar'];

const LOCALE_EXPANSION: Record<string, number> = {
  de: 1.35,
  fi: 1.4,
  fr: 1.25,
  es: 1.25,
  pt: 1.25,
  ar: 1.2,
  he: 1.2,
  ja: 1.15,
  zh: 1.15,
  ko: 1.15,
};

export function flagClippedTranslatedButtons(
  buttons: readonly ButtonLayoutSpec[],
  locales: readonly string[] = DEFAULT_QA_LOCALES,
  versionSeq: number | null = null,
): ButtonClipReport {
  const findings: LocaleButtonClipFinding[] = [];
  let clippedCount = 0;

  for (const btn of buttons) {
    const available = Math.max(0, btn.containerWidthPx - btn.paddingInlinePx - btn.iconWidthPx);
    for (const rawLoc of locales) {
      const loc = rawLoc.toLowerCase();
      const rtl = loc === 'ar' || loc === 'he' || loc === 'fa' || loc === 'ur';
      const explicit = btn.translations?.[loc];
      const translatedLabel = explicit ?? btn.label;
      const factor = LOCALE_EXPANSION[loc] ?? 1.0;
      const effectiveChars = explicit !== undefined ? [...explicit].length : [...btn.label].length * factor;
      const estimatedTextWidthPx = round1(effectiveChars * btn.fontSizePx * 0.56);
      const overflowPx = btn.allowWrap ? 0 : round1(Math.max(0, estimatedTextWidthPx - available));
      const clipped = overflowPx > 0;
      if (clipped) clippedCount += 1;
      const recommendedMinWidthPx = round1(estimatedTextWidthPx + btn.paddingInlinePx + btn.iconWidthPx + 8);
      findings.push({
        buttonId: btn.id,
        locale: loc,
        rtl,
        translatedLabel,
        estimatedTextWidthPx,
        availableWidthPx: round1(available),
        overflowPx,
        clipped,
        recommendedMinWidthPx,
      });
    }
  }

  return { versionSeq, clippedCount, findings };
}

// ---------------------------------------------------------------------------
// OT-34.14 — Export spacing and typography values for a selected component
// ---------------------------------------------------------------------------

export interface ComponentSpecInput {
  componentId: string;
  componentName: string;
  versionSeq: number | null;
  paddingBlockPx?: number | null;
  paddingInlinePx?: number | null;
  marginBlockPx?: number | null;
  marginInlinePx?: number | null;
  gapPx?: number | null;
  radiusPx?: number | null;
  fontFamily?: string | null;
  fontSizePx?: number | null;
  fontWeight?: number | null;
  lineHeightPx?: number | null;
  letterSpacingEm?: number | null;
  /** CSS properties not declared in the source rule (distinguished from real `0` measurements). */
  unresolvedProperties?: string[];
}

export interface ComponentSpecExport {
  componentId: string;
  componentName: string;
  versionSeq: number | null;
  css: string;
  designTokensJson: string;
  unresolvedProperties: string[];
}

export function exportComponentSpacingAndTypography(input: ComponentSpecInput): ComponentSpecExport {
  const slug =
    input.componentName
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-+|-+$/g, '') || 'component';
  const verNote = input.versionSeq != null ? ` (v${input.versionSeq})` : '';

  const cssLines: string[] = [`/* Component spec: ${input.componentName}${verNote} */`, `.${slug} {`];
  const spacing: Record<string, { $type: string; $value: string }> = {};
  const typography: Record<string, { $type: string; $value: string | number }> = {};
  const unresolved: string[] = [];

  const addPx = (
    cssProp: string,
    tokenKey: string,
    val: number | null | undefined,
    bucket: Record<string, { $type: string; $value: string | number }>,
  ): void => {
    if (typeof val === 'number' && Number.isFinite(val)) {
      cssLines.push(`  ${cssProp}: ${val}px;`);
      bucket[tokenKey] = { $type: 'dimension', $value: `${val}px` };
    } else {
      unresolved.push(cssProp);
    }
  };

  addPx('padding-block', 'paddingBlock', input.paddingBlockPx, spacing);
  addPx('padding-inline', 'paddingInline', input.paddingInlinePx, spacing);
  addPx('margin-block', 'marginBlock', input.marginBlockPx, spacing);
  addPx('margin-inline', 'marginInline', input.marginInlinePx, spacing);
  addPx('gap', 'gap', input.gapPx, spacing);
  addPx('border-radius', 'borderRadius', input.radiusPx, spacing);

  if (typeof input.fontFamily === 'string' && input.fontFamily.trim()) {
    cssLines.push(`  font-family: ${input.fontFamily};`);
    typography.fontFamily = { $type: 'fontFamily', $value: input.fontFamily };
  } else {
    unresolved.push('font-family');
  }
  addPx('font-size', 'fontSize', input.fontSizePx, typography);
  if (typeof input.fontWeight === 'number' && Number.isFinite(input.fontWeight)) {
    cssLines.push(`  font-weight: ${input.fontWeight};`);
    typography.fontWeight = { $type: 'fontWeight', $value: input.fontWeight };
  } else {
    unresolved.push('font-weight');
  }
  addPx('line-height', 'lineHeight', input.lineHeightPx, typography);
  if (typeof input.letterSpacingEm === 'number' && Number.isFinite(input.letterSpacingEm)) {
    cssLines.push(`  letter-spacing: ${input.letterSpacingEm}em;`);
    typography.letterSpacing = { $type: 'dimension', $value: `${input.letterSpacingEm}em` };
  } else {
    unresolved.push('letter-spacing');
  }

  const finalUnresolved = input.unresolvedProperties
    ? [...new Set([...input.unresolvedProperties, ...unresolved])]
    : unresolved;
  if (finalUnresolved.length > 0) {
    cssLines.push(`  /* Unresolved in source: ${finalUnresolved.join(', ')} */`);
  }
  cssLines.push('}', '');

  const tokens: Record<string, unknown> = {
    component: {
      id: input.componentId,
      name: input.componentName,
      version_seq: input.versionSeq,
    },
    spacing,
    typography,
    ...(finalUnresolved.length > 0 ? { unresolved: finalUnresolved } : {}),
  };

  return {
    componentId: input.componentId,
    componentName: input.componentName,
    versionSeq: input.versionSeq,
    css: cssLines.join('\n'),
    designTokensJson: JSON.stringify(tokens, null, 2),
    unresolvedProperties: finalUnresolved,
  };
}

// ---------------------------------------------------------------------------
// OT-34.15 — Show missing linked assets before creating an offline preview
// ---------------------------------------------------------------------------

export interface OfflinePinnedAssetRef {
  role: 'site' | 'brand' | 'embed' | 'image' | string;
  uri: string;
  artifactId: string;
  title: string;
  policy: string;
  missing: boolean;
}

export interface MissingAssetFinding {
  role: string;
  uri: string;
  artifactId: string;
  title: string;
  policy: string;
  remediation: string;
}

export interface OfflinePreviewPreflight {
  siteVersionSeq: number | null;
  totalLinkedAssets: number;
  resolvedAssets: number;
  missingAssets: MissingAssetFinding[];
  readyForOffline: boolean;
  summary: string;
}

export function preflightOfflinePreview(
  siteVersionSeq: number | null,
  pinned: readonly OfflinePinnedAssetRef[],
): OfflinePreviewPreflight {
  const linked = pinned.filter((r) => r.role !== 'site');
  const missingAssets: MissingAssetFinding[] = [];
  let resolvedAssets = 0;

  for (const r of linked) {
    if (r.missing) {
      const remediation =
        r.role === 'brand'
          ? 'Relink an accessible Brand Kit or approve a version before exporting.'
          : r.role === 'embed'
            ? 'Restore or relink the missing 3D embed artifact before creating the offline preview.'
            : r.role === 'image'
              ? 'Re-upload or relink the missing image asset so offline HTML has no broken images.'
              : 'Relink or remove the missing asset reference before creating the offline preview.';
      missingAssets.push({
        role: r.role,
        uri: r.uri,
        artifactId: r.artifactId,
        title: r.title,
        policy: r.policy,
        remediation,
      });
    } else {
      resolvedAssets += 1;
    }
  }

  const readyForOffline = missingAssets.length === 0;
  const summary = readyForOffline
    ? `All ${linked.length} linked ${linked.length === 1 ? 'asset is' : 'assets are'} resolved and ready for offline preview.`
    : `${missingAssets.length} of ${linked.length} linked ${linked.length === 1 ? 'asset is' : 'assets are'} missing — review before creating an offline preview.`;

  return {
    siteVersionSeq,
    totalLinkedAssets: linked.length,
    resolvedAssets,
    missingAssets,
    readyForOffline,
    summary,
  };
}

/** Read a component's ACTUAL per-state colors and focus surface from a Brand
 *  Kit color map (never inventing hover=default or active=ink when explicit
 *  state tokens exist). */
export function extractInteractiveStateSpecsFromBrand(
  colors: Readonly<Record<string, { $value?: string } | string | undefined>>,
  primaryKey = 'primary',
): InteractiveStateSpec[] {
  const pick = (...keys: string[]): string | null => {
    for (const k of keys) {
      const raw = colors[k];
      const str = typeof raw === 'string' ? raw : raw?.$value;
      if (str) {
        const hex = normalizeHexColor(str);
        if (hex) return hex;
      }
    }
    return null;
  };
  const ink = pick('ink', 'text', 'foreground', 'fg') ?? '#14122B';
  const surface = pick('surface', 'background', 'bg', 'paper') ?? '#FFFFFF';
  const primary = pick(primaryKey, 'primary', 'brand', 'main') ?? '#5B3DF5';
  const autoOn = (bg: string): string =>
    wcagContrastRatio('#FFFFFF', bg) >= wcagContrastRatio(ink, bg) ? '#FFFFFF' : ink;

  const defaultFg = pick(`${primaryKey}-fg`, 'primary-fg', 'on-primary') ?? autoOn(primary);
  const hoverBg = pick(`${primaryKey}-hover`, 'primary-hover', 'hover-bg', 'hover') ?? primary;
  const hoverFg = pick(`${primaryKey}-hover-fg`, 'primary-hover-fg', 'on-primary-hover', 'hover-fg') ?? defaultFg;
  const activeBg = pick(`${primaryKey}-active`, 'primary-active', 'primary-pressed', 'active-bg', 'active') ?? hoverBg;
  const activeFg = pick(`${primaryKey}-active-fg`, 'primary-active-fg', 'on-primary-active', 'active-fg') ?? defaultFg;
  const focusBg = pick(`${primaryKey}-focus`, 'primary-focus', 'focus-bg') ?? primary;
  const focusFg = pick(`${primaryKey}-focus-fg`, 'primary-focus-fg', 'on-primary-focus', 'focus-fg') ?? defaultFg;
  const focusRing = pick('focus-ring', 'focus', 'ring', primaryKey) ?? primary;
  const focusSurface = pick('focus-surface', 'surface', 'background', 'bg') ?? surface;
  const disabledBg = pick('disabled-bg', 'disabled', 'muted', 'surface-alt') ?? '#E5E7EB';
  const disabledFg = pick('disabled-fg', 'text-muted', 'muted-fg', 'ink') ?? ink;

  return [
    { state: 'default', fgHex: defaultFg, bgHex: primary },
    { state: 'hover', fgHex: hoverFg, bgHex: hoverBg },
    { state: 'active', fgHex: activeFg, bgHex: activeBg },
    { state: 'focus', fgHex: focusFg, bgHex: focusBg, focusRingHex: focusRing, adjacentSurfaceHex: focusSurface },
    { state: 'disabled', fgHex: disabledFg, bgHex: disabledBg },
  ];
}

export * from './designChecksExtract.ts';

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function round1(v: number): number {
  return Math.round(v * 10) / 10;
}
