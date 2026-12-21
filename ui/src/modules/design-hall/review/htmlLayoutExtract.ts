// CSS-aware HTML document height, scroll-anchor, and scaled stage element box
// extractors for CompareModal & PinHost (OT-34.05, OT-34.06).
import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import type { ElementLayoutBox, ScrollSectionAnchor } from './reviewTools.ts';

function round2(v: number): number {
  return Math.round(v * 100) / 100;
}

interface ParsedCssRule {
  selector: string;
  specificity: number;
  order: number;
  decls: Record<string, string>;
}

function parseCssDeclarations(cssText: string): Record<string, string> {
  const out: Record<string, string> = {};
  const cleaned = cssText.replace(/\/\*[\s\S]*?\*\//g, '');
  for (const part of cleaned.split(';')) {
    const colon = part.indexOf(':');
    if (colon <= 0) continue;
    const k = part.slice(0, colon).trim().toLowerCase();
    const v = part.slice(colon + 1).replace(/\s*!important\s*$/i, '').trim();
    if (k && v) out[k] = v;
  }
  return out;
}

function evaluateMediaCondition(cond: string, viewportWidthPx: number): boolean {
  const maxRe = /\(\s*max-width\s*:\s*(\d+(?:\.\d+)?)px\s*\)/gi;
  let m: RegExpExecArray | null;
  while ((m = maxRe.exec(cond)) !== null) {
    if (viewportWidthPx > Number(m[1])) return false;
  }
  const minRe = /\(\s*min-width\s*:\s*(\d+(?:\.\d+)?)px\s*\)/gi;
  while ((m = minRe.exec(cond)) !== null) {
    if (viewportWidthPx < Number(m[1])) return false;
  }
  return true;
}

function unwrapMatchingMedia(css: string, viewportWidthPx: number): string {
  let out = '';
  let i = 0;
  while (i < css.length) {
    const mediaIdx = css.indexOf('@media', i);
    if (mediaIdx === -1) {
      out += css.slice(i);
      break;
    }
    out += css.slice(i, mediaIdx);
    const openBrace = css.indexOf('{', mediaIdx);
    if (openBrace === -1) break;
    const cond = css.slice(mediaIdx + 6, openBrace).trim();
    let depth = 1;
    let j = openBrace + 1;
    while (j < css.length && depth > 0) {
      if (css[j] === '{') depth += 1;
      else if (css[j] === '}') depth -= 1;
      j += 1;
    }
    const inner = css.slice(openBrace + 1, Math.max(openBrace + 1, j - 1));
    if (evaluateMediaCondition(cond, viewportWidthPx)) {
      out += '\n' + unwrapMatchingMedia(inner, viewportWidthPx) + '\n';
    }
    i = j;
  }
  return out;
}

function selectorSpecificity(sel: string): number {
  const ids = (sel.match(/#[a-zA-Z0-9_-]+/g) ?? []).length;
  const classes = (sel.match(/\.[a-zA-Z0-9_-]+/g) ?? []).length;
  const attrs = (sel.match(/\[[^\]]+\]/g) ?? []).length;
  const tag = /^[a-zA-Z][a-zA-Z0-9-]*/.test(sel) ? 1 : 0;
  return ids * 100 + (classes + attrs) * 10 + tag;
}

function parseStyleRulesForViewport(html: string, viewportWidthPx: number): ParsedCssRule[] {
  const styleChunks: string[] = [];
  const styleRe = /<style\b[^>]*>([\s\S]*?)<\/style>/gi;
  let sm: RegExpExecArray | null;
  while ((sm = styleRe.exec(html)) !== null) {
    styleChunks.push(sm[1]);
  }
  if (styleChunks.length === 0) return [];
  const rawCss = styleChunks.join('\n').replace(/\/\*[\s\S]*?\*\//g, '');
  const activeCss = unwrapMatchingMedia(rawCss, viewportWidthPx);

  const rules: ParsedCssRule[] = [];
  const ruleRe = /([^{}@]+)\{([^{}]+)\}/g;
  let rm: RegExpExecArray | null;
  let order = 0;
  while ((rm = ruleRe.exec(activeCss)) !== null) {
    const decls = parseCssDeclarations(rm[2]);
    if (Object.keys(decls).length === 0) continue;
    for (const rawSel of rm[1].split(',')) {
      const sel = rawSel.trim();
      if (!sel || sel.startsWith('@')) continue;
      const parts = sel.split(/\s+|>/).filter(Boolean);
      const subject = parts[parts.length - 1] ?? '';
      if (!subject) continue;
      rules.push({
        selector: subject,
        specificity: selectorSpecificity(subject),
        order: order++,
        decls,
      });
    }
  }
  return rules;
}

function simpleSelectorMatches(
  selector: string,
  tag: string,
  id: string | null,
  classes: ReadonlySet<string>,
  attrs: Record<string, string>,
): boolean {
  const s = selector.replace(/:[a-zA-Z0-9_-]+(?:\([^)]*\))?/g, '').trim();
  if (!s) return false;
  if (s === '*') return true;
  const tagMatch = /^([a-zA-Z][a-zA-Z0-9-]*)/.exec(s);
  if (tagMatch && tagMatch[1].toLowerCase() !== tag) return false;
  const idRe = /#([a-zA-Z0-9_-]+)/g;
  let im: RegExpExecArray | null;
  while ((im = idRe.exec(s)) !== null) {
    if (!id || id !== im[1]) return false;
  }
  const clsRe = /\.([a-zA-Z0-9_-]+)/g;
  let cm: RegExpExecArray | null;
  while ((cm = clsRe.exec(s)) !== null) {
    if (!classes.has(cm[1])) return false;
  }
  const attrRe = /\[([a-zA-Z0-9_-]+)(?:=["']?([^"'\]]+)["']?)?\]/g;
  let am: RegExpExecArray | null;
  while ((am = attrRe.exec(s)) !== null) {
    const k = am[1].toLowerCase();
    if (!(k in attrs)) return false;
    if (am[2] !== undefined && attrs[k] !== am[2]) return false;
  }
  return true;
}

function parseElementAttributes(attrStr: string): Record<string, string> {
  const out: Record<string, string> = {};
  const re = /([a-zA-Z][a-zA-Z0-9:_-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(attrStr)) !== null) {
    out[m[1].toLowerCase()] = m[2] ?? m[3] ?? m[4] ?? '';
  }
  return out;
}

function resolveCascadedDecls(
  tag: string,
  attrs: Record<string, string>,
  rules: readonly ParsedCssRule[],
): Record<string, string> {
  const id = attrs.id?.trim() || null;
  const classes = new Set((attrs.class ?? '').split(/\s+/).filter(Boolean));
  const matched = rules
    .filter((r) => simpleSelectorMatches(r.selector, tag, id, classes, attrs))
    .sort((a, b) => a.specificity - b.specificity || a.order - b.order);
  const decls: Record<string, string> = {};
  for (const r of matched) Object.assign(decls, r.decls);
  if (attrs.style) Object.assign(decls, parseCssDeclarations(attrs.style));
  return decls;
}

function parseCssLengthPx(val: string | undefined, refPx = 0): number | null {
  if (!val) return null;
  const t = val.trim().toLowerCase();
  if (t === '0') return 0;
  const pxM = /^(-?\d+(?:\.\d+)?)px$/.exec(t);
  if (pxM) return Number(pxM[1]);
  const remM = /^(-?\d+(?:\.\d+)?)rem$/.exec(t);
  if (remM) return Number(remM[1]) * 16;
  const emM = /^(-?\d+(?:\.\d+)?)em$/.exec(t);
  if (emM) return Number(emM[1]) * 16;
  const pctM = /^(-?\d+(?:\.\d+)?)%$/.exec(t);
  if (pctM && refPx > 0) return (Number(pctM[1]) / 100) * refPx;
  const vhM = /^(-?\d+(?:\.\d+)?)vh$/.exec(t);
  if (vhM) return (Number(vhM[1]) / 100) * 800;
  return null;
}

function parseTranslateOffsets(transform: string | undefined): [number, number] {
  if (!transform) return [0, 0];
  let dx = 0;
  let dy = 0;
  const tr = /translate\(\s*([^,)]+)(?:,\s*([^)]+))?\)/i.exec(transform);
  if (tr) {
    dx += parseCssLengthPx(tr[1]) ?? 0;
    dy += parseCssLengthPx(tr[2]) ?? 0;
  }
  const tx = /translateX\(\s*([^)]+)\)/i.exec(transform);
  if (tx) dx += parseCssLengthPx(tx[1]) ?? 0;
  const ty = /translateY\(\s*([^)]+)\)/i.exec(transform);
  if (ty) dy += parseCssLengthPx(ty[1]) ?? 0;
  return [dx, dy];
}

function verticalBoxExtras(decls: Record<string, string>): number {
  let extra = 0;
  if (decls.padding) {
    const parts = decls.padding.split(/\s+/).map((p) => parseCssLengthPx(p)).filter((n): n is number => n !== null);
    if (parts.length === 1) extra += parts[0] * 2;
    else if (parts.length === 2 || parts.length === 3) extra += parts[0] + (parts[2] ?? parts[0]);
    else if (parts.length >= 4) extra += parts[0] + parts[2];
  }
  const pb = parseCssLengthPx(decls['padding-block']);
  if (pb !== null) extra += pb * 2;
  extra += (parseCssLengthPx(decls['padding-top']) ?? 0) + (parseCssLengthPx(decls['padding-bottom']) ?? 0);
  if (decls.margin) {
    const parts = decls.margin.split(/\s+/).map((p) => parseCssLengthPx(p)).filter((n): n is number => n !== null);
    if (parts.length === 1) extra += parts[0] * 2;
    else if (parts.length >= 2) extra += parts[0] + (parts[2] ?? parts[0]);
  }
  extra += (parseCssLengthPx(decls['margin-top']) ?? 0) + (parseCssLengthPx(decls['margin-bottom']) ?? 0);
  return extra;
}

interface MeasuredFlowBlock {
  id: string | null;
  tag: string;
  topPx: number;
  heightPx: number;
}

function measureHtmlFlowLayout(html: string, viewportWidthPx: number): { totalHeight: number; blocks: MeasuredFlowBlock[] } {
  const w = Math.max(280, viewportWidthPx);
  const rules = parseStyleRulesForViewport(html, w);
  const bodyHtml = html.replace(/<style[\s\S]*?<\/style>/gi, '').replace(/<script[\s\S]*?<\/script>/gi, '');
  const blockRe = /<(section|article|header|footer|main|div|p|li|h[1-6]|tr|aside|nav|form|figure)\b([^>]*)>/gi;
  const blocks: MeasuredFlowBlock[] = [];
  let yCursor = 0;
  let explicitElementSum = 0;
  let m: RegExpExecArray | null;
  while ((m = blockRe.exec(bodyHtml)) !== null) {
    const tag = m[1].toLowerCase();
    const attrs = parseElementAttributes(m[2] ?? '');
    const decls = resolveCascadedDecls(tag, attrs, rules);
    const hVal = parseCssLengthPx(decls.height) ?? parseCssLengthPx(decls['min-height']);
    const extras = verticalBoxExtras(decls);
    const estH = hVal !== null && hVal > 0 ? hVal + extras : Math.max(36, 40 + extras);
    if (hVal !== null && hVal > 0) explicitElementSum += hVal + extras;
    const id = attrs['data-testid'] || attrs['data-section'] || attrs.id || null;
    blocks.push({ id, tag, topPx: round2(yCursor), heightPx: round2(estH) });
    yCursor += estH;
  }

  const plainTextLen = bodyHtml
    .replace(/<[^>]+>/g, ' ')
    .replace(/\s+/g, ' ')
    .trim().length;
  const charsPerLine = Math.max(24, Math.floor((w - 48) / 8.5));
  const textHeight = Math.ceil(plainTextLen / charsPerLine) * 24;
  const totalHeight = Math.max(
    yCursor,
    explicitElementSum,
    Math.round((textHeight + blocks.length * 40) * (1280 / Math.max(360, w)) * 0.55) + 120,
  );
  return { totalHeight, blocks };
}

/** Estimate an HTML document's intrinsic rendered height at a given viewport
 *  width by evaluating `<style>` rules (including `@media` queries) across every
 *  matching element in the document so repeated sections (e.g. 20 × `section{height:500px}`)
 *  accumulate their real total height. */
export function estimateHtmlDocumentHeight(html: string | null, viewportWidthPx: number, minHeight = 420): number {
  if (!html) return minHeight;
  const { totalHeight } = measureHtmlFlowLayout(html, viewportWidthPx);
  const estimated = Math.max(minHeight, Math.ceil(totalHeight) + 64);
  return Math.min(200_000, estimated);
}

/** Extract ordered section anchors (`id` / `data-section` / `data-testid`) with
 *  CSS-evaluated vertical positions for synchronized scroll alignment across
 *  breakpoints with unequal document heights. */
export function extractHtmlScrollAnchors(
  html: string | null,
  viewportWidthPx: number,
  contentHeight?: number,
): ScrollSectionAnchor[] {
  if (!html) return [];
  const { totalHeight, blocks } = measureHtmlFlowLayout(html, viewportWidthPx);
  const seen = new Set<string>();
  const anchors: ScrollSectionAnchor[] = [];
  const scale = contentHeight && totalHeight > 0 ? contentHeight / totalHeight : 1;
  for (const b of blocks) {
    if (!b.id || seen.has(b.id)) continue;
    seen.add(b.id);
    anchors.push({
      id: b.id,
      topPx: round2(b.topPx * scale),
      heightPx: Math.max(24, round2(b.heightPx * scale)),
    });
  }
  return anchors;
}

/** Extract element layout boxes from HTML/SVG/JSON artifact source for pin
 *  anchoring & cross-version re-anchoring when live DOM introspection is
 *  isolated inside a `sandbox=""` iframe. Evaluates `<style>` rules (including
 *  `#id`, `.class`, `[data-*]`, `@media`, `transform: translate(...)`, and inline
 *  styles) and scales document coordinates into the actual rendered stage box. */
export function extractStageElementBoxes(
  source: string | null | undefined,
  stage: ElementLayoutBox,
  viewportWidthPx?: number,
): Record<string, ElementLayoutBox> {
  const boxes: Record<string, ElementLayoutBox> = {};
  if (!source || stage.width <= 0 || stage.height <= 0) return boxes;

  const trimmed = source.trim();
  if (trimmed.startsWith('{')) {
    try {
      const parsed = safeJsonParseObject<Record<string, unknown>>(trimmed, {});
      if (Array.isArray(parsed.elements)) {
        for (const el of parsed.elements) {
          if (!el || typeof el !== 'object') continue;
          const e = el as Record<string, unknown>;
          if (e.isDeleted === true || typeof e.id !== 'string') continue;
          if (typeof e.x === 'number' && typeof e.y === 'number') {
            boxes[e.id] = {
              x: e.x,
              y: e.y,
              width: typeof e.width === 'number' && e.width > 0 ? e.width : 120,
              height: typeof e.height === 'number' && e.height > 0 ? e.height : 48,
            };
          }
        }
        if (Object.keys(boxes).length > 0) return boxes;
      }
      if (Array.isArray(parsed.pages)) {
        let yCursor = stage.y + 16;
        for (const pg of parsed.pages) {
          const secs = pg && typeof pg === 'object' ? (pg as { sections?: unknown[] }).sections : null;
          if (!Array.isArray(secs)) continue;
          const secH = Math.max(60, Math.round((stage.height - 32) / Math.max(1, secs.length)));
          for (const sec of secs) {
            if (!sec || typeof sec !== 'object') continue;
            const id = (sec as { id?: unknown }).id;
            if (typeof id === 'string' && id) {
              boxes[id] = { x: stage.x + 16, y: yCursor, width: Math.max(40, stage.width - 32), height: secH };
              yCursor += secH;
            }
          }
        }
        if (Object.keys(boxes).length > 0) return boxes;
      }
    } catch {
      /* not JSON — fall through to HTML/SVG parser */
    }
  }

  const docW = viewportWidthPx && viewportWidthPx > 0 ? viewportWidthPx : stage.width;
  const fitScale = docW > 0 ? Math.min(1, stage.width / docW) : 1;
  const docH = fitScale > 0 ? stage.height / fitScale : stage.height;
  const rules = parseStyleRulesForViewport(source, docW);
  const bodySrc = source.replace(/<style[\s\S]*?<\/style>/gi, '').replace(/<script[\s\S]*?<\/script>/gi, '');

  const tagRe = /<([a-zA-Z][a-zA-Z0-9:-]*)\b([^>]*)>/g;
  const parsedTags: { id: string; tag: string; attrs: Record<string, string>; decls: Record<string, string> }[] = [];
  let m: RegExpExecArray | null;
  while ((m = tagRe.exec(bodySrc)) !== null) {
    const tag = m[1].toLowerCase();
    const attrs = parseElementAttributes(m[2] ?? '');
    const id = (attrs['data-testid'] || attrs.id || attrs['data-node'] || attrs['data-slot'] || '').trim();
    if (!id || parsedTags.some((t) => t.id === id)) continue;
    const decls = resolveCascadedDecls(tag, attrs, rules);
    parsedTags.push({ id, tag, attrs, decls });
  }

  const readNumAttr = (attrs: Record<string, string>, name: string): number | null => {
    const raw = attrs[name];
    if (raw === undefined) return null;
    const n = Number(raw);
    return Number.isFinite(n) ? n : null;
  };

  const count = Math.max(1, parsedTags.length);
  const slotH = Math.max(44, docH / count);
  let flowY = 0;
  parsedTags.forEach((t, idx) => {
    const d = t.decls;
    const [tx, ty] = parseTranslateOffsets(d.transform);
    const widthDoc =
      parseCssLengthPx(d.width, docW) ??
      parseCssLengthPx(d['inline-size'], docW) ??
      readNumAttr(t.attrs, 'width') ??
      Math.max(80, docW - 48);
    const heightDoc =
      parseCssLengthPx(d.height, docH) ??
      parseCssLengthPx(d['block-size'], docH) ??
      parseCssLengthPx(d['min-height'], docH) ??
      readNumAttr(t.attrs, 'height') ??
      Math.max(36, slotH - 8);

    const explicitX =
      parseCssLengthPx(d.left, docW) ??
      parseCssLengthPx(d['inset-inline-start'], docW) ??
      readNumAttr(t.attrs, 'x');
    const rightDoc = parseCssLengthPx(d.right, docW) ?? parseCssLengthPx(d['inset-inline-end'], docW);
    const xDoc =
      (explicitX !== null
        ? explicitX
        : rightDoc !== null
          ? Math.max(0, docW - rightDoc - widthDoc)
          : (parseCssLengthPx(d['margin-left'], docW) ?? 24)) + tx;

    const explicitY =
      parseCssLengthPx(d.top, docH) ??
      parseCssLengthPx(d['inset-block-start'], docH) ??
      readNumAttr(t.attrs, 'y');
    const bottomDoc = parseCssLengthPx(d.bottom, docH) ?? parseCssLengthPx(d['inset-block-end'], docH);
    const marginTop = parseCssLengthPx(d['margin-top'], docH) ?? 0;
    const yDoc =
      (explicitY !== null
        ? explicitY
        : bottomDoc !== null
          ? Math.max(0, docH - bottomDoc - heightDoc)
          : (flowY > 0 ? flowY : idx * slotH) + marginTop) + ty;

    if (explicitY === null && bottomDoc === null) {
      flowY = yDoc + heightDoc + (parseCssLengthPx(d['margin-bottom'], docH) ?? 8);
    }

    boxes[t.id] = {
      x: round2(stage.x + xDoc * fitScale),
      y: round2(stage.y + yDoc * fitScale),
      width: round2(Math.max(4, widthDoc * fitScale)),
      height: round2(Math.max(4, heightDoc * fitScale)),
    };
  });
  return boxes;
}
