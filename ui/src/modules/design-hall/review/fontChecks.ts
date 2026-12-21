// ---------------------------------------------------------------------------
// OT-34.09 — Preview missing fonts and their actual fallback metrics
// ---------------------------------------------------------------------------

export interface FontMetrics {
  family: string;
  avgCharWidthEm: number;
  xHeightEm: number;
  capHeightEm: number;
  ascentEm: number;
  descentEm: number;
  lineHeightEm: number;
  metricsSource?: 'measured' | 'table' | 'unavailable';
}

export interface FontFallbackFinding {
  role: string;
  declaredStack: string;
  primaryFamily: string;
  primaryAvailable: boolean;
  resolvedFallback: string;
  primaryMetrics: FontMetrics;
  fallbackMetrics: FontMetrics;
  widthDeltaPct: number;
  xHeightDeltaPct: number;
  lineHeightDeltaPct: number;
  reflowRisk: 'none' | 'low' | 'medium' | 'high' | 'unknown';
  cssSizeAdjustPct: number;
  measurementStatus: 'measured' | 'table' | 'unavailable';
}

export interface FontFallbackReport {
  versionSeq: number | null;
  missingCount: number;
  findings: FontFallbackFinding[];
}

const FONT_METRICS_TABLE: Record<string, FontMetrics> = {
  inter: { family: 'Inter', avgCharWidthEm: 0.515, xHeightEm: 0.545, capHeightEm: 0.727, ascentEm: 0.969, descentEm: 0.242, lineHeightEm: 1.211 },
  'sf pro': { family: 'SF Pro', avgCharWidthEm: 0.502, xHeightEm: 0.525, capHeightEm: 0.705, ascentEm: 0.952, descentEm: 0.241, lineHeightEm: 1.193 },
  'sf pro text': { family: 'SF Pro', avgCharWidthEm: 0.502, xHeightEm: 0.525, capHeightEm: 0.705, ascentEm: 0.952, descentEm: 0.241, lineHeightEm: 1.193 },
  '-apple-system': { family: 'SF Pro', avgCharWidthEm: 0.502, xHeightEm: 0.525, capHeightEm: 0.705, ascentEm: 0.952, descentEm: 0.241, lineHeightEm: 1.193 },
  'system-ui': { family: 'SF Pro', avgCharWidthEm: 0.502, xHeightEm: 0.525, capHeightEm: 0.705, ascentEm: 0.952, descentEm: 0.241, lineHeightEm: 1.193 },
  'helvetica neue': { family: 'Helvetica Neue', avgCharWidthEm: 0.518, xHeightEm: 0.517, capHeightEm: 0.714, ascentEm: 0.952, descentEm: 0.213, lineHeightEm: 1.165 },
  helvetica: { family: 'Helvetica Neue', avgCharWidthEm: 0.518, xHeightEm: 0.517, capHeightEm: 0.714, ascentEm: 0.952, descentEm: 0.213, lineHeightEm: 1.165 },
  arial: { family: 'Arial', avgCharWidthEm: 0.522, xHeightEm: 0.519, capHeightEm: 0.716, ascentEm: 0.905, descentEm: 0.212, lineHeightEm: 1.15 },
  'sans-serif': { family: 'Arial', avgCharWidthEm: 0.522, xHeightEm: 0.519, capHeightEm: 0.716, ascentEm: 0.905, descentEm: 0.212, lineHeightEm: 1.15 },
  'playfair display': { family: 'Playfair Display', avgCharWidthEm: 0.468, xHeightEm: 0.482, capHeightEm: 0.708, ascentEm: 1.082, descentEm: 0.251, lineHeightEm: 1.333 },
  georgia: { family: 'Georgia', avgCharWidthEm: 0.538, xHeightEm: 0.481, capHeightEm: 0.693, ascentEm: 0.917, descentEm: 0.219, lineHeightEm: 1.136 },
  serif: { family: 'Georgia', avgCharWidthEm: 0.538, xHeightEm: 0.481, capHeightEm: 0.693, ascentEm: 0.917, descentEm: 0.219, lineHeightEm: 1.136 },
  'jetbrains mono': { family: 'JetBrains Mono', avgCharWidthEm: 0.6, xHeightEm: 0.55, capHeightEm: 0.73, ascentEm: 1.02, descentEm: 0.3, lineHeightEm: 1.32 },
  menlo: { family: 'Menlo', avgCharWidthEm: 0.602, xHeightEm: 0.547, capHeightEm: 0.729, ascentEm: 0.928, descentEm: 0.236, lineHeightEm: 1.164 },
  monospace: { family: 'Menlo', avgCharWidthEm: 0.602, xHeightEm: 0.547, capHeightEm: 0.729, ascentEm: 0.928, descentEm: 0.236, lineHeightEm: 1.164 },
  'ui-monospace': { family: 'Menlo', avgCharWidthEm: 0.602, xHeightEm: 0.547, capHeightEm: 0.729, ascentEm: 0.928, descentEm: 0.236, lineHeightEm: 1.164 },
};

export const GENERIC_FAMILIES = new Set(['sans-serif', 'serif', 'monospace', 'system-ui', '-apple-system', 'ui-monospace']);

export function stripQuotes(raw: string): string {
  return raw.trim().replace(/^["']+|["']+$/g, '');
}

export function knownFontMetrics(
  family: string,
  measuredMetrics?: Readonly<Record<string, FontMetrics>>,
): FontMetrics {
  const clean = stripQuotes(family);
  const key = clean.toLowerCase();
  const measured = measuredMetrics?.[key] ?? measuredMetrics?.[clean];
  if (measured) return { ...measured, metricsSource: 'measured' };
  const fromTable = FONT_METRICS_TABLE[key];
  if (fromTable) return { ...fromTable, metricsSource: 'table' };
  return {
    family: clean || 'sans-serif',
    avgCharWidthEm: 0,
    xHeightEm: 0,
    capHeightEm: 0,
    ascentEm: 0,
    descentEm: 0,
    lineHeightEm: 0,
    metricsSource: 'unavailable',
  };
}

export function analyzeFontFallbacks(
  stacks: readonly { role: string; stack: string }[],
  availableFonts: readonly string[],
  versionSeq: number | null = null,
  measuredMetrics?: Readonly<Record<string, FontMetrics>>,
): FontFallbackReport {
  const available = new Set(availableFonts.map((f) => stripQuotes(f).toLowerCase()));
  const findings: FontFallbackFinding[] = [];
  let missingCount = 0;

  for (const { role, stack } of stacks) {
    const families = stack
      .split(',')
      .map(stripQuotes)
      .filter(Boolean);
    const primary = families[0] ?? 'sans-serif';
    const isAvail = (fam: string) => GENERIC_FAMILIES.has(fam.toLowerCase()) || available.has(fam.toLowerCase());
    const primaryAvailable = isAvail(primary);
    const resolved = families.find(isAvail) ?? 'Arial';
    if (!primaryAvailable) missingCount += 1;

    const pm = knownFontMetrics(primary, measuredMetrics);
    const fm = knownFontMetrics(resolved, measuredMetrics);
    const unavailable = pm.metricsSource === 'unavailable' || fm.metricsSource === 'unavailable';
    const measurementStatus: FontFallbackFinding['measurementStatus'] = unavailable
      ? 'unavailable'
      : pm.metricsSource === 'measured' || fm.metricsSource === 'measured'
        ? 'measured'
        : 'table';

    const widthDeltaPct = unavailable ? 0 : pctDelta(fm.avgCharWidthEm, pm.avgCharWidthEm);
    const xHeightDeltaPct = unavailable ? 0 : pctDelta(fm.xHeightEm, pm.xHeightEm);
    const lineHeightDeltaPct = unavailable ? 0 : pctDelta(fm.lineHeightEm, pm.lineHeightEm);
    const cssSizeAdjustPct =
      !unavailable && fm.avgCharWidthEm > 0 ? round1((pm.avgCharWidthEm / fm.avgCharWidthEm) * 100) : 100;

    const maxAbs = Math.max(Math.abs(widthDeltaPct), Math.abs(xHeightDeltaPct), Math.abs(lineHeightDeltaPct));
    const reflowRisk: FontFallbackFinding['reflowRisk'] = primaryAvailable
      ? 'none'
      : unavailable
        ? 'unknown'
        : maxAbs >= 10
          ? 'high'
          : maxAbs >= 4
            ? 'medium'
            : 'low';

    findings.push({
      role,
      declaredStack: stack,
      primaryFamily: primary,
      primaryAvailable,
      resolvedFallback: fm.family,
      primaryMetrics: pm,
      fallbackMetrics: fm,
      widthDeltaPct,
      xHeightDeltaPct,
      lineHeightDeltaPct,
      reflowRisk,
      cssSizeAdjustPct,
      measurementStatus,
    });
  }

  return { versionSeq, missingCount, findings };
}

function round1(v: number): number {
  return Math.round(v * 10) / 10;
}

function pctDelta(actual: number, expected: number): number {
  if (expected <= 0) return 0;
  return round1(((actual - expected) / expected) * 100);
}
