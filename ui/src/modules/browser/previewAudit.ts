// Standalone local HTML preview audit & mode comparison:
// - OT-23.19: List local assets unavailable in a standalone HTML preview
// - OT-23.20: Compare preview behavior with scripts disabled and sandboxed
// - OT-23.21: Expose blocked preview resources in a user-readable report
//
// Every audit record is explicitly bound to `sourceId` (the local file path or
// file name) so switching between two local HTML previews never displays stale
// audit findings from the previous file.

import { plural } from '../../lib/plural.ts';

export interface UnavailableLocalAsset {
  sourceId: string;
  tag: string;
  attribute: string;
  rawRef: string;
  assetKind: 'image' | 'stylesheet' | 'script' | 'media' | 'frame' | 'font' | 'other';
  reason: string;
}

export interface ScriptModeComparison {
  sourceId: string;
  inlineScriptCount: number;
  externalScriptCount: number;
  inlineEventHandlerCount: number;
  noscriptBlockCount: number;
  dynamicDomApis: string[];
  hasDifferences: boolean;
  disabledBehavior: string[];
  sandboxedBehavior: string[];
  summary: string;
}

export interface BlockedPreviewResource {
  sourceId: string;
  category:
    | 'external_resource'
    | 'local_asset'
    | 'inline_script'
    | 'meta_refresh'
    | 'form_submission'
    | 'base_uri'
    | 'csp_runtime';
  /** Distinguishes static HTML/JS policy predictions from live observed
   *  `securitypolicyviolation` events reported by the active frame (OT-23.21). */
  detectionSource?: 'static' | 'runtime';
  target: string;
  policyRule: string;
  userReason: string;
}

export interface RuntimeCspViolation {
  sourceId: string;
  frameInstanceId?: string;
  blockedUri: string;
  effectiveDirective: string;
}

export interface BlockedPreviewReport {
  sourceId: string;
  scriptsEnabled: boolean;
  totalBlocked: number;
  staticPredictedCount: number;
  runtimeObservedCount: number;
  items: BlockedPreviewResource[];
  summary: string;
}

function isRemoteRef(ref: string): boolean {
  return /^(?:https?:)?\/\//i.test(ref);
}

function isInlineSafeRef(ref: string): boolean {
  return /^(?:data:|blob:|#|mailto:|tel:|about:blank)/i.test(ref);
}

function isJavascriptRef(ref: string): boolean {
  return /^javascript:/i.test(ref);
}

function isUnavailableLocalRef(ref: string): boolean {
  const trimmed = ref.trim();
  if (!trimmed || isInlineSafeRef(trimmed) || isRemoteRef(trimmed) || isJavascriptRef(trimmed)) {
    return false;
  }
  return true;
}

function kindForTag(tag: string, rel = ''): UnavailableLocalAsset['assetKind'] {
  const t = tag.toLowerCase();
  if (t === 'img') return 'image';
  if (t === 'script') return 'script';
  if (t === 'link') {
    const r = rel.toLowerCase();
    if (r.includes('stylesheet')) return 'stylesheet';
    if (r.includes('icon')) return 'image';
    return 'other';
  }
  if (t === 'audio' || t === 'video' || t === 'source') return 'media';
  if (t === 'iframe' || t === 'embed' || t === 'object') return 'frame';
  if (t === 'css') return 'font';
  return 'other';
}

function readAttr(attrs: string, name: string): string | null {
  const m = new RegExp(`\\b${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i').exec(attrs);
  const val = (m?.[1] ?? m?.[2] ?? m?.[3] ?? '').trim();
  return val || null;
}

/** Split an HTML `srcset` attribute into candidate URLs without breaking
 *  `data:` URIs that contain commas (OT-23.19). */
export function parseSrcsetCandidates(raw: string): string[] {
  const out: string[] = [];
  let i = 0;
  const len = raw.length;
  while (i < len) {
    while (i < len && /[\s,]/.test(raw[i])) i += 1;
    if (i >= len) break;
    const start = i;
    // data: URLs contain a comma after `;base64` or mime type — read until whitespace.
    if (/^data:/i.test(raw.slice(i))) {
      while (i < len && !/\s/.test(raw[i])) i += 1;
    } else {
      while (i < len && !/[\s,]/.test(raw[i])) i += 1;
    }
    const url = raw.slice(start, i).trim();
    // Skip optional descriptor (e.g. `1x`, `2x`, `480w`) until the next comma.
    while (i < len && raw[i] !== ',') i += 1;
    if (i < len && raw[i] === ',') i += 1;
    if (url) out.push(url);
  }
  return out;
}

/** List relative/local assets that cannot load inside an opaque standalone
 *  HTML preview (OT-23.19), including `<img srcset>` and `<source srcset>`. */
export function listUnavailableLocalAssets(html: string, sourceId: string): UnavailableLocalAsset[] {
  if (!html) return [];
  const out: UnavailableLocalAsset[] = [];
  const seen = new Set<string>();

  const tagRe = /<(img|script|link|source|audio|video|iframe|embed|object)\b([^>]*)>/gi;
  for (const m of html.matchAll(tagRe)) {
    const tag = (m[1] ?? '').toLowerCase();
    const attrs = m[2] ?? '';
    const rel = readAttr(attrs, 'rel') ?? '';
    const attrName = tag === 'link' ? 'href' : tag === 'object' ? 'data' : 'src';
    const rawRef = readAttr(attrs, attrName);
    if (rawRef && isUnavailableLocalRef(rawRef)) {
      const key = `${tag}:${attrName}:${rawRef}`;
      if (!seen.has(key)) {
        seen.add(key);
        out.push({
          sourceId,
          tag,
          attribute: attrName,
          rawRef,
          assetKind: kindForTag(tag, rel),
          reason: 'Standalone previews run in an isolated opaque frame without access to sibling local files.',
        });
      }
    }

    // Inspect srcset on <img> and <source> elements (OT-23.19).
    if (tag === 'img' || tag === 'source') {
      const srcset = readAttr(attrs, 'srcset');
      if (srcset) {
        for (const candidate of parseSrcsetCandidates(srcset)) {
          if (!isUnavailableLocalRef(candidate)) continue;
          const key = `${tag}:srcset:${candidate}`;
          if (seen.has(key)) continue;
          seen.add(key);
          out.push({
            sourceId,
            tag,
            attribute: 'srcset',
            rawRef: candidate,
            assetKind: 'image',
            reason: 'Standalone previews run in an isolated opaque frame without access to sibling local srcset files.',
          });
        }
      }
    }
  }

  // CSS url(...) references inside <style> blocks or style attributes.
  const cssUrlRe = /url\(\s*['"]?([^'")\s]+)['"]?\s*\)/gi;
  for (const m of html.matchAll(cssUrlRe)) {
    const rawRef = (m[1] ?? '').trim();
    if (!rawRef || !isUnavailableLocalRef(rawRef)) continue;
    const key = `css:url:${rawRef}`;
    if (seen.has(key)) continue;
    seen.add(key);
    const kind: UnavailableLocalAsset['assetKind'] = /\.(?:woff2?|ttf|otf|eot)$/i.test(rawRef)
      ? 'font'
      : 'image';
    out.push({
      sourceId,
      tag: 'style',
      attribute: 'url()',
      rawRef,
      assetKind: kind,
      reason: 'Referenced local stylesheet asset cannot be read from an isolated preview.',
    });
  }

  return out;
}

/** Compare preview behavior with scripts disabled vs sandboxed scripts
 *  (OT-23.20). */
export function comparePreviewScriptModes(html: string, sourceId: string): ScriptModeComparison {
  const inlineScripts: string[] = [];
  let externalScriptCount = 0;
  for (const m of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
    const attrs = m[1] ?? '';
    const body = (m[2] ?? '').trim();
    if (readAttr(attrs, 'src')) externalScriptCount += 1;
    else if (body) inlineScripts.push(body);
  }

  const inlineEventHandlerCount = (html.match(/\bon[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi) ?? []).length;
  const noscriptBlockCount = (html.match(/<noscript\b[^>]*>[\s\S]*?<\/noscript>/gi) ?? []).length;

  const combinedScript = inlineScripts.join('\n');
  const dynamicDomApis: string[] = [];
  const apiChecks: ReadonlyArray<readonly [RegExp, string]> = [
    [/\b(?:innerHTML|outerHTML|textContent|appendChild|createElement)\b/, 'DOM updates'],
    [/\bdocument\.write\b/, 'document.write()'],
    [/\b(?:fetch|XMLHttpRequest|WebSocket)\b/, 'Network calls (blocked by CSP)'],
    [/\b(?:localStorage|sessionStorage|document\.cookie)\b/, 'Storage / cookies (blocked on opaque origin)'],
    [/\baddEventListener\b/, 'Event listeners'],
  ];
  for (const [re, label] of apiChecks) {
    if (re.test(combinedScript)) dynamicDomApis.push(label);
  }

  const hasDifferences =
    inlineScripts.length > 0 || inlineEventHandlerCount > 0 || noscriptBlockCount > 0;

  const disabledBehavior: string[] = [
    'Runs inside sandbox="" with script-src \'none\'.',
    inlineScripts.length > 0
      ? `${plural(inlineScripts.length, 'inline <script> block')} will not execute.`
      : 'No inline <script> blocks are suppressed.',
    inlineEventHandlerCount > 0
      ? `${plural(inlineEventHandlerCount, 'inline event handler')} remain inert.`
      : 'No inline event handlers detected.',
    ...(noscriptBlockCount > 0
      ? [`${plural(noscriptBlockCount, '<noscript> fallback block')} are rendered.`]
      : []),
  ];

  const sandboxedBehavior: string[] = [
    'Runs inside sandbox="allow-scripts" on an opaque null origin with default-src \'none\'.',
    inlineScripts.length > 0
      ? `${plural(inlineScripts.length, 'inline <script> block')} execute in-memory.`
      : 'No inline scripts to execute.',
    externalScriptCount > 0
      ? `${plural(externalScriptCount, 'external/local <script src> file')} stay blocked.`
      : 'External network requests and sibling files stay blocked.',
    'Cookies, localStorage, parent DOM access, and form submissions remain blocked.',
  ];

  const summary = hasDifferences
    ? `Sandboxed scripts change this preview (${plural(inlineScripts.length, 'inline script')}, ${plural(inlineEventHandlerCount, 'handler')}${noscriptBlockCount > 0 ? `, ${noscriptBlockCount} <noscript>` : ''}).`
    : 'No inline scripts or handlers detected; scripts-disabled and sandboxed modes render identically.';

  return {
    sourceId,
    inlineScriptCount: inlineScripts.length,
    externalScriptCount,
    inlineEventHandlerCount,
    noscriptBlockCount,
    dynamicDomApis,
    hasDifferences,
    disabledBehavior,
    sandboxedBehavior,
    summary,
  };
}

/** Build a user-readable report of every resource blocked by the standalone
 *  preview sandbox & CSP policy (OT-23.21), distinguishing static predictions
 *  from runtime `securitypolicyviolation` events strictly bound to `sourceId`
 *  (and `activeFrameInstanceId` when provided so stale frames never leak). */
export function buildBlockedPreviewReport(
  html: string,
  sourceId: string,
  scriptsEnabled: boolean,
  runtimeViolations: readonly (
    | { blockedUri: string; effectiveDirective: string; sourceId?: string; frameInstanceId?: string }
  )[] = [],
  activeFrameInstanceId?: string,
): BlockedPreviewReport {
  const items: BlockedPreviewResource[] = [];

  // 1. Unavailable local assets.
  for (const asset of listUnavailableLocalAssets(html, sourceId)) {
    items.push({
      sourceId,
      category: 'local_asset',
      detectionSource: 'static',
      target: asset.rawRef,
      policyRule: `Isolated preview (<${asset.tag} ${asset.attribute}>)`,
      userReason: `Local ${asset.assetKind} “${asset.rawRef}” isn’t bundled in this standalone preview.`,
    });
  }

  // 2. External network resources blocked by `default-src 'none'` (tags + srcset).
  const extTagRe = /<(img|script|link|source|audio|video|iframe|embed|object)\b([^>]*)>/gi;
  const seenExt = new Set<string>();
  for (const m of html.matchAll(extTagRe)) {
    const tag = (m[1] ?? '').toLowerCase();
    const attrs = m[2] ?? '';
    const attrName = tag === 'link' ? 'href' : tag === 'object' ? 'data' : 'src';
    const rawRef = readAttr(attrs, attrName);
    if (rawRef && isRemoteRef(rawRef) && !seenExt.has(rawRef)) {
      seenExt.add(rawRef);
      items.push({
        sourceId,
        category: 'external_resource',
        detectionSource: 'static',
        target: rawRef,
        policyRule: "default-src 'none'",
        userReason: `External <${tag}> request to ${rawRef} is blocked to keep local previews offline and private.`,
      });
    }
    if (tag === 'img' || tag === 'source') {
      const srcset = readAttr(attrs, 'srcset');
      if (srcset) {
        for (const cand of parseSrcsetCandidates(srcset)) {
          if (!isRemoteRef(cand) || seenExt.has(cand)) continue;
          seenExt.add(cand);
          items.push({
            sourceId,
            category: 'external_resource',
            detectionSource: 'static',
            target: cand,
            policyRule: "default-src 'none'",
            userReason: `External <${tag} srcset> request to ${cand} is blocked to keep local previews offline and private.`,
          });
        }
      }
    }
  }

  // 3. Inline scripts: blocked when scripts disabled; when scripts enabled,
  // flag static script-initiated network calls (fetch/XHR/WebSocket) too.
  if (!scriptsEnabled) {
    let idx = 0;
    for (const m of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
      const attrs = m[1] ?? '';
      const body = (m[2] ?? '').trim();
      if (readAttr(attrs, 'src') || !body) continue;
      idx += 1;
      items.push({
        sourceId,
        category: 'inline_script',
        detectionSource: 'static',
        target: `Inline <script> #${idx}`,
        policyRule: "script-src 'none'",
        userReason: `Inline script #${idx} is blocked while scripts are disabled. Choose “Run scripts…” to run it sandboxed.`,
      });
    }
  } else {
    const scriptNetRe = /\b(?:fetch|open|WebSocket)\s*\(\s*(?:['"](?:GET|POST|PUT|DELETE|PATCH|HEAD)['"]\s*,\s*)?['"]((?:https?:|wss?:)?\/\/[^'"]+)['"]/gi;
    for (const m of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
      const attrs = m[1] ?? '';
      const body = (m[2] ?? '').trim();
      if (readAttr(attrs, 'src') || !body) continue;
      for (const nm of body.matchAll(scriptNetRe)) {
        const target = (nm[1] ?? '').trim();
        if (!target || seenExt.has(target)) continue;
        seenExt.add(target);
        items.push({
          sourceId,
          category: 'external_resource',
          detectionSource: 'static',
          target,
          policyRule: "connect-src 'none' (default-src 'none')",
          userReason: `Predicted blocked script network request to ${target} under preview CSP.`,
        });
      }
    }
  }

  // 4. Stripped meta-refresh redirects.
  for (const m of html.matchAll(/<meta\b[^>]*http-equiv\s*=\s*["']?refresh\b[^>]*>/gi)) {
    items.push({
      sourceId,
      category: 'meta_refresh',
      detectionSource: 'static',
      target: m[0].slice(0, 100),
      policyRule: 'meta-refresh stripped',
      userReason: 'Automatic <meta http-equiv="refresh"> redirect was stripped so the preview stays on this file.',
    });
  }

  // 5. Blocked form actions.
  for (const m of html.matchAll(/<form\b([^>]*)>/gi)) {
    const action = readAttr(m[1] ?? '', 'action') ?? '(current form)';
    items.push({
      sourceId,
      category: 'form_submission',
      detectionSource: 'static',
      target: action,
      policyRule: "form-action 'none'",
      userReason: `Form submission to “${action}” is blocked inside local previews.`,
    });
  }

  // 6. Blocked <base> tags.
  for (const m of html.matchAll(/<base\b([^>]*)>/gi)) {
    const href = readAttr(m[1] ?? '', 'href') ?? '(base)';
    items.push({
      sourceId,
      category: 'base_uri',
      detectionSource: 'static',
      target: href,
      policyRule: "base-uri 'none'",
      userReason: `<base href="${href}"> is blocked so relative URLs cannot be rewritten.`,
    });
  }

  // 7. Runtime CSP violations strictly bound to the current file & frame instance.
  const seenRuntime = new Set<string>();
  for (const v of runtimeViolations) {
    if (v.sourceId && v.sourceId !== sourceId) continue;
    if (activeFrameInstanceId && v.frameInstanceId && v.frameInstanceId !== activeFrameInstanceId) continue;
    const key = `${v.effectiveDirective}:${v.blockedUri}`;
    if (seenRuntime.has(key)) continue;
    seenRuntime.add(key);
    items.push({
      sourceId,
      category: 'csp_runtime',
      detectionSource: 'runtime',
      target: v.blockedUri || 'inline',
      policyRule: v.effectiveDirective || 'CSP',
      userReason: `Observed runtime block by ${v.effectiveDirective || 'sandbox policy'}: ${v.blockedUri || 'inline resource'}.`,
    });
  }

  const runtimeObservedCount = items.filter((i) => i.detectionSource === 'runtime').length;
  const staticPredictedCount = items.length - runtimeObservedCount;
  const summary =
    items.length === 0
      ? 'No resources were blocked in this preview.'
      : runtimeObservedCount > 0 && staticPredictedCount > 0
        ? `${plural(runtimeObservedCount, 'runtime block')} observed · ${plural(staticPredictedCount, 'static policy block')} predicted.`
        : runtimeObservedCount > 0
          ? `${plural(runtimeObservedCount, 'runtime block')} observed in this isolated preview.`
          : `${plural(staticPredictedCount, 'resource')} blocked or unavailable in this standalone preview (static analysis).`;

  return {
    sourceId,
    scriptsEnabled,
    totalBlocked: items.length,
    staticPredictedCount,
    runtimeObservedCount,
    items,
    summary,
  };
}
