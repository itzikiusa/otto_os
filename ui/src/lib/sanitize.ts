// Allowlist HTML sanitizer for rendered markdown (`{@html}` sinks). No npm
// dependency — DOMParser-based, two passes to a fixpoint:
//   1. structure: disallowed elements are REMOVED (dangerous containers) or
//      UNWRAPPED (unknown formatting → children hoisted) until none remain, so
//      hoisted children are themselves re-examined (`<section><img onerror>`);
//   2. attributes: every remaining element is scrubbed — event handlers, unknown
//      attributes, and URLs outside the scheme allow-list are dropped.
// Defense-in-depth for vault notes, agent transcript prose and tool output
// (WebFetch text is attacker-controlled) rendered to HTML.

export const ALLOWED_TAGS = new Set([
  'a', 'abbr', 'b', 'blockquote', 'br', 'code', 'del', 'details', 'div', 'em',
  'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'hr', 'i', 'img', 'input', 'kbd', 'li',
  'mark', 'ol', 'p', 'pre', 's', 'small', 'span', 'strong', 'sub', 'summary',
  'sup', 'table', 'tbody', 'td', 'tfoot', 'th', 'thead', 'tr', 'ul',
]);
/** Dropped wholesale (content included); everything else not allowed is unwrapped. */
const REMOVE_TAGS = new Set([
  'script', 'style', 'iframe', 'frame', 'frameset', 'object', 'embed', 'applet',
  'form', 'link', 'meta', 'base', 'svg', 'math', 'template', 'noscript', 'textarea',
  'select', 'option', 'video', 'audio', 'source', 'track', 'canvas',
]);

/** Attributes allowed per-tag (plus the global set). */
const GLOBAL_ATTRS = new Set(['class', 'id', 'title', 'dir', 'lang']);
const TAG_ATTRS: Record<string, Set<string>> = {
  a: new Set(['href', 'target', 'rel']),
  // data-asset: a vault attachment path; the reading view sets `src` to an
  // authed blob URL on the live element (blob: never passes `urlOk`).
  img: new Set(['src', 'alt', 'width', 'height', 'loading', 'data-asset']),
  input: new Set(['type', 'checked', 'disabled']),
  ol: new Set(['start']),
  td: new Set(['colspan', 'rowspan', 'align']),
  th: new Set(['colspan', 'rowspan', 'align']),
  div: new Set(['data-embed-path', 'data-path', 'data-diagram']),
  span: new Set(['data-tag', 'data-path']),
};
/** data-* carriers the renderer itself emits on anchors. */
const A_DATA = new Set(['data-path', 'data-raw', 'data-anchor', 'data-unresolved']);

/** Control chars / whitespace stripped, lower-cased — what the URL parser sees. */
function squash(v: string): string {
  return v.replace(/[\u0000-\u0020\u007f-\u00a0\s]/g, '').toLowerCase();
}

/** A network-path reference (`//host/x`; browsers also read `\` as `/`, so
 *  `/\host` and `\\host` too) has no scheme but leaves the app's origin — it
 *  is an EXTERNAL link, not a relative one (S18-07). */
export function isNetworkPath(v: string): boolean {
  return /^[/\\]{2}/.test(squash(v));
}

/** External = leaves the app: http(s) or a network-path reference. Such
 *  anchors always get `target=_blank rel=noopener noreferrer`, so a click can
 *  never navigate the app's own webview to another site. */
export function isExternalHref(v: string): boolean {
  return /^https?:/.test(squash(v)) || isNetworkPath(v);
}

/** Strict allow-list for Otto's internal thread/turn navigation links
 *  (`otto://thread/<encodedThreadId>[?turn=<encodedTurnId>]`). */
export function isInternalThreadHref(v: string): boolean {
  const t = v.trim();
  return /^otto:\/\/thread\/[A-Za-z0-9._~%-]+(?:\?turn=[A-Za-z0-9._~%-]+)?$/i.test(t);
}

/** Scheme allow-list. Control chars / whitespace are stripped BEFORE the scheme
 *  check so `java\tscript:` (and entity-decoded variants) can't slip through;
 *  a URL with no scheme (relative, `#anchor`, `?q`) is fine, and a
 *  network-path one (`//host`) is judged as https. */
export function urlOk(v: string, tag: string): boolean {
  let t = squash(v);
  if (t === '') return true;
  if (isNetworkPath(t)) t = `https:${t}`;
  const m = /^([a-z][a-z0-9+.-]*):/.exec(t);
  if (!m) return true; // relative / fragment / query — no scheme
  const scheme = m[1];
  if (scheme === 'http' || scheme === 'https' || scheme === 'mailto') return true;
  if (scheme === 'otto') return tag === 'a' && isInternalThreadHref(v);
  if (scheme === 'data') {
    return tag === 'img' && t.startsWith('data:image/') && !t.startsWith('data:image/svg');
  }
  return false;
}

let cachedParserCtor: typeof DOMParser | null = null;
let cachedParser: DOMParser | null = null;

function getDomParser(): DOMParser {
  if (!cachedParser || cachedParserCtor !== DOMParser) {
    cachedParserCtor = DOMParser;
    cachedParser = new DOMParser();
  }
  return cachedParser;
}

/** Sanitize an HTML string for safe `{@html}` injection. `postProcess` runs on
 *  the SANITIZED tree before it is serialized, so a caller that adds trusted
 *  attributes (md.ts: `tabindex` on wide blocks) does it on the same DOM
 *  instead of re-parsing the output (V10: one parse, one serialize). */
export function sanitizeHtml(html: string, postProcess?: (body: HTMLElement) => void): string {
  const doc = getDomParser().parseFromString(`<body>${html}</body>`, 'text/html');
  const body = doc.body;

  // Single iterative DFS traversal: removes dangerous subtrees, unwraps unknown
  // elements in place (re-visiting hoisted children so nested disallowed nodes
  // reach a fixpoint in the same pass), and scrubs attributes on every allowed
  // element — zero `querySelectorAll('*')` passes.
  let cur: Node | null = body.firstChild;
  while (cur) {
    if (cur.nodeType !== 1) {
      cur = cur.firstChild ?? nextSkippingSubtree(cur, body);
      continue;
    }
    const el = cur as Element;
    const tag = el.tagName.toLowerCase();
    if (!ALLOWED_TAGS.has(tag)) {
      if (REMOVE_TAGS.has(tag)) {
        const next = nextSkippingSubtree(el, body);
        el.remove();
        cur = next;
        continue;
      }
      const parent = el.parentNode;
      const firstHoisted = el.firstChild;
      if (parent && firstHoisted) {
        while (el.firstChild) parent.insertBefore(el.firstChild, el);
      }
      const next = firstHoisted ?? nextSkippingSubtree(el, body);
      el.remove();
      cur = next;
      continue;
    }
    if (tag === 'input' && el.getAttribute('type') !== 'checkbox') {
      const next = nextSkippingSubtree(el, body);
      el.remove();
      cur = next;
      continue;
    }
    scrubAttributes(el, tag);
    cur = el.firstChild ?? nextSkippingSubtree(el, body);
  }

  postProcess?.(body);
  return body.innerHTML;
}

function scrubAttributes(node: Element, tag: string): void {
  const allowedTagAttrs = TAG_ATTRS[tag];
  for (let i = node.attributes.length - 1; i >= 0; i--) {
    const attr = node.attributes[i];
    const name = attr.name.toLowerCase();
    const ok =
      !name.startsWith('on') &&
      (GLOBAL_ATTRS.has(name) || allowedTagAttrs?.has(name) || (tag === 'a' && A_DATA.has(name)));
    if (!ok) {
      node.removeAttribute(attr.name);
      continue;
    }
    if ((name === 'href' || name === 'src') && !urlOk(attr.value, tag)) {
      node.removeAttribute(attr.name);
    }
  }
  // External links never keep an opener; internal ones never get a target.
  if (tag === 'a') {
    const href = node.getAttribute('href') || '';
    if (isExternalHref(href)) {
      // Make a network-path link explicit: `//evil/x` → `https://evil/x`.
      if (isNetworkPath(href)) node.setAttribute('href', `https://${href.replace(/^[\u0000-\u0020\s/\\]+/, '')}`);
      node.setAttribute('target', '_blank');
      node.setAttribute('rel', 'noopener noreferrer');
    } else {
      node.removeAttribute('target');
    }
  } else if (tag === 'input') {
    // Only GFM task checkboxes, always inert.
    node.setAttribute('disabled', '');
  }
}

function nextSkippingSubtree(node: Node, root: Node): Node | null {
  let n: Node | null = node;
  while (n && n !== root) {
    if (n.nextSibling) return n.nextSibling;
    n = n.parentNode;
  }
  return null;
}
