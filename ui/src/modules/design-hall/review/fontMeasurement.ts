import { GENERIC_FAMILIES, stripQuotes, type FontMetrics } from './fontChecks.ts';

export interface FontFaceLike {
  family: string;
  status: string;
}

export interface FontMeasurementEnv {
  createCanvas: () => { getContext: (kind: '2d') => CanvasRenderingContext2D | null };
  fonts?: Iterable<FontFaceLike> & { check?: (font: string) => boolean };
}

/**
 * Returns true ONLY when a `FontFaceSet` actually contains a loaded `FontFace`
 * matching `familyKey`. Never trusts `document.fonts.check()` alone because per
 * the CSS Font Loading spec `check()` returns `true` for any nonexistent family
 * when no matching `@font-face` needs loading.
 */
function hasLoadedFontFace(
  fonts: FontMeasurementEnv['fonts'],
  familyKey: string,
): boolean {
  if (!fonts) return false;
  try {
    if (typeof (fonts as Iterable<FontFaceLike>)[Symbol.iterator] === 'function') {
      for (const face of fonts as Iterable<FontFaceLike>) {
        if (!face || typeof face.family !== 'string') continue;
        if (stripQuotes(face.family).toLowerCase() === familyKey && face.status === 'loaded') {
          return true;
        }
      }
    }
  } catch {
    /* ignore FontFaceSet iteration errors */
  }
  return false;
}

/** Testable core for `detectAvailableAndMeasuredFonts` that requires real
 *  evidence of the face (either a Canvas fallback width delta or a genuinely
 *  loaded matching `FontFace`) before marking a family installed. */
export function detectAvailableAndMeasuredFontsWithEnv(
  declaredFamilies: readonly string[],
  env: FontMeasurementEnv,
): { available: string[]; measured: Record<string, FontMetrics> } {
  const available: string[] = [];
  const measured: Record<string, FontMetrics> = {};

  const canvas = env.createCanvas();
  const ctx = canvas.getContext('2d');
  if (!ctx) return { available, measured };

  const SIZE = 64;
  const SAMPLE = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789';
  const baseWidth = (base: string): number => {
    ctx.font = `${SIZE}px ${base}`;
    return ctx.measureText(SAMPLE).width;
  };
  const monoBase = baseWidth('monospace');
  const serifBase = baseWidth('serif');
  const sansBase = baseWidth('sans-serif');

  const measureFamily = (fam: string): FontMetrics => {
    const quoted = GENERIC_FAMILIES.has(fam.toLowerCase()) ? fam : `"${fam.replace(/"/g, '')}"`;
    ctx.font = `${SIZE}px ${quoted}, sans-serif`;
    const sampleM = ctx.measureText(SAMPLE);
    const xM = ctx.measureText('x');
    const hM = ctx.measureText('H');
    const avgCharWidthEm = Math.round((sampleM.width / SAMPLE.length / SIZE) * 1000) / 1000;
    const ascent =
      typeof sampleM.fontBoundingBoxAscent === 'number' && sampleM.fontBoundingBoxAscent > 0
        ? sampleM.fontBoundingBoxAscent
        : sampleM.actualBoundingBoxAscent || SIZE * 0.9;
    const descent =
      typeof sampleM.fontBoundingBoxDescent === 'number' && sampleM.fontBoundingBoxDescent > 0
        ? sampleM.fontBoundingBoxDescent
        : sampleM.actualBoundingBoxDescent || SIZE * 0.22;
    const xHeightEm =
      xM.actualBoundingBoxAscent > 0 ? Math.round((xM.actualBoundingBoxAscent / SIZE) * 1000) / 1000 : 0.52;
    const capHeightEm =
      hM.actualBoundingBoxAscent > 0 ? Math.round((hM.actualBoundingBoxAscent / SIZE) * 1000) / 1000 : 0.71;
    const ascentEm = Math.round((ascent / SIZE) * 1000) / 1000;
    const descentEm = Math.round((descent / SIZE) * 1000) / 1000;
    return {
      family: fam,
      avgCharWidthEm,
      xHeightEm,
      capHeightEm,
      ascentEm,
      descentEm,
      lineHeightEm: Math.round((ascentEm + descentEm) * 1000) / 1000,
      metricsSource: 'measured',
    };
  };

  const seen = new Set<string>();
  for (const raw of declaredFamilies) {
    const fam = stripQuotes(raw);
    const key = fam.toLowerCase();
    if (!fam || seen.has(key)) continue;
    seen.add(key);

    if (GENERIC_FAMILIES.has(key)) {
      available.push(fam);
      measured[key] = measureFamily(fam);
      continue;
    }

    const q = `"${fam.replace(/"/g, '')}"`;
    ctx.font = `${SIZE}px ${q}, monospace`;
    const wMono = ctx.measureText(SAMPLE).width;
    ctx.font = `${SIZE}px ${q}, serif`;
    const wSerif = ctx.measureText(SAMPLE).width;
    ctx.font = `${SIZE}px ${q}, sans-serif`;
    const wSans = ctx.measureText(SAMPLE).width;
    const canvasHit =
      Math.abs(wMono - monoBase) > 0.5 ||
      Math.abs(wSerif - serifBase) > 0.5 ||
      Math.abs(wSans - sansBase) > 0.5;
    const loadedWebFontHit = hasLoadedFontFace(env.fonts, key);

    if (canvasHit || loadedWebFontHit) {
      available.push(fam);
      measured[key] = measureFamily(fam);
    }
  }
  return { available, measured };
}

/** Detect which font families are actually installed in the live browser
 *  rendering context and measure their real em-normalized glyph metrics using
 *  Canvas 2D `measureText` (plus loaded `FontFace` entries in `document.fonts`).
 *  Safe no-op in non-DOM runtimes (returns empty lists). */
export function detectAvailableAndMeasuredFonts(
  declaredFamilies: readonly string[],
): { available: string[]; measured: Record<string, FontMetrics> } {
  if (typeof document === 'undefined') return { available: [], measured: {} };
  return detectAvailableAndMeasuredFontsWithEnv(declaredFamilies, {
    createCanvas: () => document.createElement('canvas'),
    fonts: document.fonts as unknown as FontMeasurementEnv['fonts'],
  });
}
