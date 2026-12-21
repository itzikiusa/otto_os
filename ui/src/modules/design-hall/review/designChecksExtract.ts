// Extracted CSS/HTML source extractors & Brand Kit state/version resolvers
// for DesignChecksPanel (OT-34.10, OT-34.11, OT-34.13, OT-34.14).
import {
  normalizeHexColor,
  type ButtonLayoutSpec,
  type ComponentSpecInput,
  type InteractiveStateSpec,
} from './designChecks.ts';

/**
 * Persist edited interactive state specs back into a Brand Kit color map under
 * the exact token keys read by `extractInteractiveStateSpecsFromBrand`,
 * including `focus` foreground (`${primaryKey}-focus-fg`), background
 * (`${primaryKey}-focus`), ring (`focus-ring`), and adjacent surface (`focus-surface`).
 */
export function applyInteractiveStateSpecsToBrandColors<T extends { $value: string }>(
  colors: Readonly<Record<string, T>>,
  primaryKey: string,
  draftSpecs: readonly InteractiveStateSpec[],
): Record<string, T> {
  const baseKey = primaryKey || 'primary';
  const next = { ...colors } as Record<string, T>;
  const setTok = (key: string, hex: string): void => {
    const existing = next[key];
    next[key] = (existing ? { ...existing, $value: hex } : { $value: hex }) as T;
  };
  for (const st of draftSpecs) {
    const fg = normalizeHexColor(st.fgHex);
    const bg = normalizeHexColor(st.bgHex);
    if (st.state === 'default') {
      if (bg) setTok(baseKey, bg);
      if (fg) setTok(`${baseKey}-fg`, fg);
    } else if (st.state === 'hover') {
      if (bg) setTok(`${baseKey}-hover`, bg);
      if (fg) setTok(`${baseKey}-hover-fg`, fg);
    } else if (st.state === 'active') {
      if (bg) setTok(`${baseKey}-active`, bg);
      if (fg) setTok(`${baseKey}-active-fg`, fg);
    } else if (st.state === 'focus') {
      if (bg) setTok(`${baseKey}-focus`, bg);
      if (fg) setTok(`${baseKey}-focus-fg`, fg);
      const ring = st.focusRingHex ? normalizeHexColor(st.focusRingHex) : null;
      const surface = st.adjacentSurfaceHex ? normalizeHexColor(st.adjacentSurfaceHex) : null;
      if (ring) setTok('focus-ring', ring);
      if (surface) setTok('focus-surface', surface);
    } else if (st.state === 'disabled') {
      if (bg) setTok('disabled-bg', bg);
      if (fg) setTok('disabled-fg', fg);
    }
  }
  return next;
}

/**
 * Resolve which Brand Kit version ID should be scanned for off-palette literal
 * colors (OT-34.11) according to the `uses_tokens` link policy:
 * - `pinned`: the exact `pinnedVersionId`
 * - `follow_approved`: `artifact.approved_version_id` (else `head.id`)
 * - `follow_latest`: `head.id`
 */
export function resolveLinkedBrandKitVersionId(
  detail: {
    artifact: { approved_version_id?: string | null; head_version_id?: string | null };
    head?: { id: string } | null;
  },
  policy?: string | null,
  pinnedVersionId?: string | null,
): string | null {
  if (policy === 'pinned' && pinnedVersionId) return pinnedVersionId;
  if (policy === 'follow_latest') return detail.head?.id ?? detail.artifact.head_version_id ?? null;
  return detail.artifact.approved_version_id ?? detail.head?.id ?? detail.artifact.head_version_id ?? null;
}

function parseCssDecls(cssText: string): Record<string, string> {
  const map: Record<string, string> = {};
  const cleaned = cssText.replace(/\/\*[\s\S]*?\*\//g, '');
  for (const decl of cleaned.split(';')) {
    const colon = decl.indexOf(':');
    if (colon <= 0) continue;
    const k = decl.slice(0, colon).trim().toLowerCase();
    const v = decl.slice(colon + 1).replace(/\s*!important\s*$/i, '').trim();
    if (k && v) map[k] = v;
  }
  return map;
}

function parseCssLenPx(v: string | undefined, fontSizePx = 16): number | null {
  if (!v) return null;
  const t = v.trim().toLowerCase();
  if (t === '0') return 0;
  const pxM = /^(-?\d+(?:\.\d+)?)px$/.exec(t);
  if (pxM) return Number(pxM[1]);
  const remM = /^(-?\d+(?:\.\d+)?)rem$/.exec(t);
  if (remM) return Number(remM[1]) * 16;
  const emM = /^(-?\d+(?:\.\d+)?)em$/.exec(t);
  if (emM) return Number(emM[1]) * fontSizePx;
  return null;
}

function parseCssShorthandBox(v: string | undefined, fontSizePx = 16): [number, number, number, number] | null {
  if (!v) return null;
  const parts = v
    .trim()
    .split(/\s+/)
    .map((p) => parseCssLenPx(p, fontSizePx));
  if (parts.length === 0 || parts.some((n) => n === null)) return null;
  const nums = parts as number[];
  if (nums.length === 1) return [nums[0], nums[0], nums[0], nums[0]];
  if (nums.length === 2) return [nums[0], nums[1], nums[0], nums[1]];
  if (nums.length === 3) return [nums[0], nums[1], nums[2], nums[1]];
  return [nums[0], nums[1], nums[2], nums[3]];
}

interface SimpleCssRule {
  selector: string;
  specificity: number;
  order: number;
  decls: Record<string, string>;
}

function parseSourceCssRules(source: string): SimpleCssRule[] {
  const chunks: string[] = [];
  const styleRe = /<style\b[^>]*>([\s\S]*?)<\/style>/gi;
  let sm: RegExpExecArray | null;
  while ((sm = styleRe.exec(source)) !== null) chunks.push(sm[1]);
  const cssText = (chunks.length > 0 ? chunks.join('\n') : !/<[a-zA-Z]/.test(source) ? source : '')
    .replace(/\/\*[\s\S]*?\*\//g, '');
  if (!cssText.trim()) return [];
  const rules: SimpleCssRule[] = [];
  const ruleRe = /([^{}@]+)\{([^{}]+)\}/g;
  let rm: RegExpExecArray | null;
  let order = 0;
  while ((rm = ruleRe.exec(cssText)) !== null) {
    const decls = parseCssDecls(rm[2]);
    if (Object.keys(decls).length === 0) continue;
    for (const rawSel of rm[1].split(',')) {
      const sel = rawSel.trim();
      if (!sel || sel.startsWith('@')) continue;
      const parts = sel.split(/\s+|>/).filter(Boolean);
      const subject = parts[parts.length - 1] ?? '';
      if (!subject) continue;
      const ids = (subject.match(/#[a-zA-Z0-9_-]+/g) ?? []).length;
      const classes = (subject.match(/\.[a-zA-Z0-9_-]+/g) ?? []).length;
      const attrs = (subject.match(/\[[^\]]+\]/g) ?? []).length;
      const tag = /^[a-zA-Z][a-zA-Z0-9-]*/.test(subject) ? 1 : 0;
      rules.push({ selector: subject, specificity: ids * 100 + (classes + attrs) * 10 + tag, order: order++, decls });
    }
  }
  return rules;
}

function cssSubjectMatches(
  subject: string,
  tag: string,
  id: string | null,
  classes: ReadonlySet<string>,
  attrs: Record<string, string>,
): boolean {
  const s = subject.replace(/:[a-zA-Z0-9_-]+(?:\([^)]*\))?/g, '').trim();
  if (!s) return false;
  if (s === '*') return true;
  const tagM = /^([a-zA-Z][a-zA-Z0-9-]*)/.exec(s);
  if (tagM && tagM[1].toLowerCase() !== tag) return false;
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

function parseTagAttrs(attrStr: string): Record<string, string> {
  const out: Record<string, string> = {};
  const re = /([a-zA-Z][a-zA-Z0-9:_-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(attrStr)) !== null) {
    out[m[1].toLowerCase()] = m[2] ?? m[3] ?? m[4] ?? '';
  }
  return out;
}

/** Extract interactive button dimensions and translated labels directly from
 *  HTML/CSS artifact source — cascading `<style>` stylesheet rules (`.class`,
 *  `#id`, `tag`, `[data-*]`) and inline `style` — for live i18n clipping checks
 *  (OT-34.13). */
export function extractButtonsFromHtmlSource(source: string | null | undefined): ButtonLayoutSpec[] {
  if (!source) return [];
  const rules = parseSourceCssRules(source);
  const bodySrc = source.replace(/<style[\s\S]*?<\/style>/gi, '').replace(/<script[\s\S]*?<\/script>/gi, '');
  const out: ButtonLayoutSpec[] = [];
  const btnRe = /<(button|a)\b([^>]*)>([\s\S]*?)<\/\1>/gi;
  let m: RegExpExecArray | null;
  let idx = 0;
  while ((m = btnRe.exec(bodySrc)) !== null) {
    const tag = m[1].toLowerCase();
    const attrsStr = m[2] ?? '';
    const innerText = (m[3] ?? '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();
    if (!innerText) continue;
    idx += 1;
    const attrs = parseTagAttrs(attrsStr);
    const id = attrs['data-testid'] || attrs.id || `button-${idx}`;
    const classes = new Set((attrs.class ?? '').split(/\s+/).filter(Boolean));
    const matched = rules
      .filter((r) => cssSubjectMatches(r.selector, tag, attrs.id ?? null, classes, attrs))
      .sort((a, b) => a.specificity - b.specificity || a.order - b.order);
    const decls: Record<string, string> = {};
    for (const r of matched) Object.assign(decls, r.decls);
    if (attrs.style) Object.assign(decls, parseCssDecls(attrs.style));

    const fontSizePx = parseCssLenPx(decls['font-size']) ?? 14;
    const widthPx =
      parseCssLenPx(decls.width, fontSizePx) ??
      parseCssLenPx(decls['max-width'], fontSizePx) ??
      parseCssLenPx(decls['inline-size'], fontSizePx) ??
      120;

    const padShorthand = parseCssShorthandBox(decls.padding, fontSizePx);
    const padInlineDecl = parseCssLenPx(decls['padding-inline'], fontSizePx);
    const padLeft =
      parseCssLenPx(decls['padding-left'], fontSizePx) ??
      parseCssLenPx(decls['padding-inline-start'], fontSizePx);
    const padRight =
      parseCssLenPx(decls['padding-right'], fontSizePx) ??
      parseCssLenPx(decls['padding-inline-end'], fontSizePx);

    let padInline: number;
    if (padInlineDecl !== null) {
      padInline = padInlineDecl * 2;
    } else if (padLeft !== null || padRight !== null) {
      const defSide = padShorthand ? padShorthand[1] : 12;
      padInline = (padLeft ?? defSide) + (padRight ?? defSide);
    } else if (padShorthand) {
      padInline = padShorthand[1] + padShorthand[3];
    } else {
      padInline = widthPx <= 64 ? 8 : 24;
    }

    const ws = (decls['white-space'] ?? '').toLowerCase();
    const allowWrap = ws === 'normal' || ws === 'pre-wrap' || ws === 'break-spaces';
    const translations: Record<string, string> = {};
    for (const [k, v] of Object.entries(attrs)) {
      if (k.startsWith('data-i18n-')) {
        const loc = k.slice('data-i18n-'.length).trim().toLowerCase();
        if (loc) translations[loc] = v;
      }
    }
    out.push({
      id,
      label: innerText,
      containerWidthPx: widthPx,
      paddingInlinePx: padInline,
      fontSizePx,
      iconWidthPx: /<svg\b/i.test(m[3] ?? '') ? 18 : 0,
      allowWrap,
      translations,
    });
  }
  return out;
}

/** Extract inspectable component spacing & typography specs directly from
 *  HTML/CSS artifact source and optional version number (OT-34.14).
 *  Preserves explicit CSS zero (`0` / `0px`) and leaves undeclared properties
 *  as `null` (unresolved) instead of inventing synthetic defaults. */
export function extractComponentSpecsFromSource(
  source: string | null | undefined,
  versionSeq: number | null = null,
  fallbackFont?: string | null,
): ComponentSpecInput[] {
  if (!source) return [];
  const specs: ComponentSpecInput[] = [];
  const seen = new Set<string>();

  const parseEm = (v: string | undefined): number | null => {
    if (!v) return null;
    const t = v.trim().toLowerCase();
    if (t === '0' || t === 'normal') return 0;
    const m = /^(-?\d+(?:\.\d+)?)em$/.exec(t);
    return m ? Number(m[1]) : null;
  };

  const makeSpec = (id: string, name: string, decls: Record<string, string>): ComponentSpecInput => {
    const fontSizePx = parseCssLenPx(decls['font-size']);
    const refFs = fontSizePx ?? 16;
    const pad = parseCssShorthandBox(decls.padding, refFs);
    const mar = parseCssShorthandBox(decls.margin, refFs);

    const padBlock =
      parseCssLenPx(decls['padding-block'], refFs) ??
      parseCssLenPx(decls['padding-top'], refFs) ??
      parseCssLenPx(decls['padding-bottom'], refFs) ??
      (pad ? pad[0] : null);
    const padInline =
      parseCssLenPx(decls['padding-inline'], refFs) ??
      parseCssLenPx(decls['padding-left'], refFs) ??
      parseCssLenPx(decls['padding-right'], refFs) ??
      (pad ? pad[1] : null);
    const marBlock =
      parseCssLenPx(decls['margin-block'], refFs) ??
      parseCssLenPx(decls['margin-top'], refFs) ??
      parseCssLenPx(decls['margin-bottom'], refFs) ??
      (mar ? mar[0] : null);
    const marInline =
      parseCssLenPx(decls['margin-inline'], refFs) ??
      parseCssLenPx(decls['margin-left'], refFs) ??
      parseCssLenPx(decls['margin-right'], refFs) ??
      (mar ? mar[1] : null);
    const gapPx = parseCssLenPx(decls.gap, refFs);
    const radiusPx = parseCssLenPx(decls['border-radius'], refFs);
    const fontFamily = decls['font-family'] ?? (fallbackFont && decls['font-size'] ? fallbackFont : null);
    const fwRaw = decls['font-weight'];
    const fontWeight =
      fwRaw === 'bold' ? 700 : fwRaw === 'normal' ? 400 : fwRaw && Number.isFinite(Number(fwRaw)) ? Number(fwRaw) : null;
    const lhRaw = decls['line-height'];
    const lineHeightPx =
      parseCssLenPx(lhRaw, refFs) ??
      (lhRaw && Number.isFinite(Number(lhRaw)) && fontSizePx !== null
        ? Math.round(Number(lhRaw) * fontSizePx * 10) / 10
        : null);
    const letterSpacingEm = parseEm(decls['letter-spacing']);

    return {
      componentId: id,
      componentName: name,
      versionSeq,
      paddingBlockPx: padBlock,
      paddingInlinePx: padInline,
      marginBlockPx: marBlock,
      marginInlinePx: marInline,
      gapPx,
      radiusPx,
      fontFamily,
      fontSizePx,
      fontWeight,
      lineHeightPx,
      letterSpacingEm,
    };
  };

  const ruleRe = /([.#][a-zA-Z0-9_-]+)\s*\{([^}]+)\}/g;
  let rm: RegExpExecArray | null;
  while ((rm = ruleRe.exec(source)) !== null) {
    const sel = rm[1].trim();
    const id = sel.replace(/^[.#]/, '');
    if (seen.has(id)) continue;
    seen.add(id);
    const decls = parseCssDecls(rm[2]);
    specs.push(makeSpec(id, sel, decls));
  }

  const elRe = /<([a-zA-Z][a-zA-Z0-9-]*)\b([^>]*\bstyle=["']([^"']+)["'][^>]*)>/gi;
  let emMatch: RegExpExecArray | null;
  let auto = 0;
  while ((emMatch = elRe.exec(source)) !== null) {
    const tag = emMatch[1].toLowerCase();
    const attrs = emMatch[2] ?? '';
    const style = emMatch[3] ?? '';
    const id =
      /\b(?:data-testid|id)=["']([^"']+)["']/i.exec(attrs)?.[1] ??
      /\bclass=["']([^\s"']+)/i.exec(attrs)?.[1] ??
      `${tag}-${++auto}`;
    if (seen.has(id)) continue;
    seen.add(id);
    specs.push(makeSpec(id, id, parseCssDecls(style)));
  }

  return specs;
}
