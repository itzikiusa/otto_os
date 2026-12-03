// Vault reading-view renderer: marked (GFM) + Obsidian constructs — wikilinks
// `[[target|alias]]`, embeds `![[target]]`, inline `#tags`, `%%comments%%`,
// callouts `> [!note]` — resolved against the note's indexed outgoing links,
// syntax-highlighted via lib/hl, and passed through the allowlist sanitizer.

import { Marked, type MarkedExtension } from 'marked';
import { autoLang, canonicalLang, ensureHljs, highlightLine, highlightLines, langFromPath } from '../hl';
import { sanitizeHtml } from '../sanitize';
import { escapeHtml } from '../html.ts';
import type { VaultOutgoingLink } from '../api/types';

export interface RenderCtx {
  /** Resolve a raw link target → vault path (from the note's outgoing links). */
  resolve: (raw: string) => string | null;
  /** Authenticated blob URL for an attachment path (may be null while loading). */
  assetUrl: (path: string) => string | null;
  /** Emit `<img data-asset="path">` (no `src`) for every attachment instead of
   *  asking `assetUrl`: the host fills `src` on the live element, so an image
   *  landing never re-renders the note (the vault reading view). */
  lazyAssets?: boolean;
  /** Chat code blocks (agents/conversation/codeBlocks.ts): the fence is
   *  highlighted as ONE block and emitted one `<span class="cl">` per line (line
   *  numbers, wrapping and folding hang off it), an untagged fence is
   *  auto-detected, and a fence title — ```` ```rust src/retry.rs ```` or
   *  ```` ```ts title="x.ts" ```` — rides on the code's `title` for the host to
   *  lift into its header. Off for the vault (its reading view is unchanged). */
  codeLines?: boolean;
  /** Extra marked extensions applied after the vault's own (renderer overrides
   *  may return `false` to fall back to the vault renderer). */
  use?: MarkedExtension[];
}

/** An attachment image: a lazy placeholder, a resolved blob, or pending. */
function assetImg(ctx: RenderCtx, dst: string, alt: string, label: string): string {
  if (ctx.lazyAssets) return `<img data-asset="${esc(dst)}" alt="${esc(alt)}" loading="lazy" />`;
  const url = ctx.assetUrl(dst);
  return url
    ? `<img src="${esc(url)}" alt="${esc(alt)}" loading="lazy" />`
    : `<span class="embed-pending" data-path="${esc(dst)}">${esc(label)}</span>`;
}

const esc = escapeHtml;

export function slugifyHeading(text: string): string {
  return text
    .toLowerCase()
    .trim()
    .replace(/[^\p{L}\p{N}\s-]/gu, '')
    .replace(/\s+/g, '-');
}

const IMG_EXT = /\.(png|jpe?g|gif|webp|svg|avif|bmp)$/i;

// Diagram fences render as live diagrams in the reading view (NoteView's
// post-render pass feeds them to the lazy mermaid/D2 bridges). Agents often
// emit mermaid WITHOUT a language tag, so a bare fence whose first line is a
// mermaid grammar keyword ("flowchart LR", "sequenceDiagram", …) counts too.
const MERMAID_START =
  /^\s*(flowchart|graph|sequenceDiagram|classDiagram|stateDiagram(?:-v2)?|erDiagram|journey|gantt|pie\b|mindmap|timeline|quadrantChart|gitGraph|sankey-beta|xychart-beta|block-beta|C4Context|C4Container|C4Component|C4Dynamic)\b/;

/** 'mermaid' | 'd2' when a fenced block should render as a diagram. */
export function diagramKind(lang: string | null, text: string): 'mermaid' | 'd2' | null {
  if (lang === 'mermaid') return 'mermaid';
  if (lang === 'd2') return 'd2';
  if (!lang) {
    const first = text.split('\n').find((l) => l.trim().length > 0) ?? '';
    if (MERMAID_START.test(first)) return 'mermaid';
  }
  return null;
}

/** Build a per-note renderer map from its indexed outgoing links. */
export function resolverFrom(outgoing: VaultOutgoingLink[]): (raw: string) => string | null {
  const map = new Map<string, string | null>();
  for (const l of outgoing) map.set(l.raw_target.toLowerCase(), l.dst_path);
  return (raw) => map.get(raw.trim().toLowerCase()) ?? null;
}

/** Strip frontmatter — the Properties panel shows it; the body view doesn't. */
export function stripFrontmatter(raw: string): string {
  if (!raw.startsWith('---')) return raw;
  const m = raw.match(/^---\r?\n[\s\S]*?\r?\n(?:---|\.\.\.)[^\n]*\r?\n?/);
  return m ? raw.slice(m[0].length) : raw;
}

/** Remove %%comments%% (incl. multiline) outside fenced code blocks. */
export function stripComments(md: string): string {
  // Segment the document into fenced-code vs prose runs; strip only in prose.
  const segs: { code: boolean; lines: string[] }[] = [{ code: false, lines: [] }];
  let inFence: string | null = null;
  for (const line of md.split('\n')) {
    const t = line.trimStart();
    if (inFence) {
      segs[segs.length - 1].lines.push(line);
      if (t.startsWith(inFence)) {
        inFence = null;
        segs.push({ code: false, lines: [] });
      }
      continue;
    }
    if (t.startsWith('```') || t.startsWith('~~~')) {
      inFence = t.slice(0, 3);
      segs.push({ code: true, lines: [line] });
      continue;
    }
    segs[segs.length - 1].lines.push(line);
  }
  return segs
    .filter((s) => s.lines.length > 0)
    .map((s) =>
      s.code
        ? s.lines.join('\n')
        : s.lines.join('\n').replace(/%%[\s\S]*?%%/g, '').replace(/%%[\s\S]*$/g, ''),
    )
    .join('\n');
}

// Scoped per-parse context ref so compiled `Marked` instances can be cached and
// reused across streaming ticks without allocating `new Marked().use(...)` each
// time. Re-entrant via save/restore in `renderNoteUnsanitized`.
let activeCtx: RenderCtx | null = null;
function currentCtx(): RenderCtx {
  if (!activeCtx) throw new Error('markdown renderer invoked outside renderNoteUnsanitized');
  return activeCtx;
}

function createMarked(extra?: MarkedExtension[]): Marked {
  const m = new Marked({ gfm: true, breaks: true, async: false });

  m.use({
    extensions: [
      {
        name: 'vaultEmbed',
        level: 'inline',
        start(src: string) {
          return src.indexOf('![[');
        },
        tokenizer(src: string) {
          const match = /^!\[\[([^\]]+)\]\]/.exec(src);
          if (!match) return undefined;
          return { type: 'vaultEmbed', raw: match[0], target: match[1] };
        },
        renderer(token) {
          const ctx = currentCtx();
          const inner = String((token as unknown as { target: string }).target);
          const [t] = inner.split('|');
          const [target] = t.split('#');
          const dst = ctx.resolve(target.trim());
          if (dst && IMG_EXT.test(dst)) return assetImg(ctx, dst, target.trim(), target.trim());
          if (dst) {
            // The title is a real link to the source note, so the embed opens
            // from the keyboard too (the div itself is not focusable).
            return `<div class="note-embed" data-embed-path="${esc(dst)}"><a class="embed-title" href="#" data-path="${esc(dst)}">${esc(target.trim())}</a></div>`;
          }
          return `<a class="internal-link unresolved" href="#" data-raw="${esc(target.trim())}" data-unresolved="1" title="Missing note">${esc(inner)}</a>`;
        },
      },
      {
        name: 'wikilink',
        level: 'inline',
        start(src: string) {
          return src.indexOf('[[');
        },
        tokenizer(src: string) {
          const match = /^\[\[([^\]]+)\]\]/.exec(src);
          if (!match) return undefined;
          return { type: 'wikilink', raw: match[0], inner: match[1] };
        },
        renderer(token) {
          const ctx = currentCtx();
          const inner = String((token as unknown as { inner: string }).inner);
          const [targetPart, alias] = splitOnce(inner, '|');
          const [target, anchor] = splitOnce(targetPart, '#');
          const label = alias ?? (anchor ? `${target.trim()} › ${anchor}` : target.trim());
          const dst = target.trim() ? ctx.resolve(target.trim()) : null;
          if (!target.trim() && anchor) {
            // [[#heading]] — same-note anchor.
            return `<a class="internal-link" href="#h-${esc(slugifyHeading(anchor))}">${esc(label)}</a>`;
          }
          if (dst) {
            const anchorAttr = anchor ? ` data-anchor="${esc(anchor)}"` : '';
            return `<a class="internal-link" href="#" data-path="${esc(dst)}"${anchorAttr}>${esc(label)}</a>`;
          }
          return `<a class="internal-link unresolved" href="#" data-raw="${esc(target.trim())}" data-unresolved="1" title="Missing note">${esc(label)}</a>`;
        },
      },
      {
        name: 'vaultTag',
        level: 'inline',
        start(src: string) {
          return src.indexOf('#');
        },
        tokenizer(src: string, tokens: unknown[]) {
          // Only when preceded by start/whitespace/( — marked gives us the
          // remaining src, so check the previous token's tail via lookbehind
          // being unavailable: require the # at position 0 of src (marked
          // splits inline text at `start()` hits).
          const match = /^#([\p{L}\p{N}_][\p{L}\p{N}_\-/]*)/u.exec(src);
          if (!match) return undefined;
          if (!/\p{L}/u.test(match[1])) return undefined; // needs a letter
          void tokens;
          return { type: 'vaultTag', raw: match[0], tag: match[1] };
        },
        renderer(token) {
          const tag = String((token as unknown as { tag: string }).tag);
          return `<span class="tag" data-tag="${esc(tag)}">#${esc(tag)}</span>`;
        },
      },
    ],
    renderer: {
      heading({ tokens, depth }) {
        const text = this.parser.parseInline(tokens);
        // Strip tags to a fixpoint — a single pass leaves nested remnants
        // like `<scr<script>ipt>` behind (CodeQL js/incomplete-multi-character-sanitization).
        let plain = text;
        for (let prev = ''; prev !== plain; ) {
          prev = plain;
          plain = plain.replace(/<[^>]*>/g, '');
        }
        return `<h${depth} id="h-${esc(slugifyHeading(plain))}">${text}</h${depth}>\n`;
      },
      code({ text, lang }) {
        const ctx = currentCtx();
        const l = (lang || '').trim().split(/\s+/)[0] || null;
        const diagram = diagramKind(l?.toLowerCase() ?? null, text);
        if (diagram) {
          // Source travels as text content (survives the sanitizer); the
          // post-render pass swaps it for the rendered SVG.
          return `<div class="diagram-block" data-diagram="${diagram}"><pre class="diagram-src">${esc(text)}</pre></div>\n`;
        }
        if (ctx.codeLines) return chatCode(text, lang ?? '');
        const hlLang = l && langFromPath(`x.${l}`) ? l : l;
        const lines = text.split('\n').map((line) => highlightLine(line, hlLang)).join('\n');
        // `language-x` (the common convention) lets a host label the block —
        // the chat's code-block toolbar (agents/conversation/codeBlocks.ts).
        const langCls = l && /^[\w+#.-]+$/.test(l) ? ` language-${l}` : '';
        return `<pre><code class="hljs${langCls}">${lines}</code></pre>\n`;
      },
      blockquote({ tokens }) {
        const body = this.parser.parse(tokens);
        const m = /^<p>\[!(\w+)\]([+-])?\s*/.exec(body);
        if (m) {
          const kind = m[1].toLowerCase();
          const rest = body.slice(0, m.index) + '<p>' + body.slice(m.index + m[0].length);
          return `<blockquote class="callout callout-${esc(kind)}"><div class="callout-title">${esc(m[1])}</div>${rest}</blockquote>\n`;
        }
        return `<blockquote>${body}</blockquote>\n`;
      },
      link({ href, title, tokens }) {
        const ctx = currentCtx();
        const text = this.parser.parseInline(tokens);
        const t = title ? ` title="${esc(title)}"` : '';
        if (/^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith('//')) {
          return `<a href="${esc(href)}"${t} target="_blank" rel="noopener noreferrer">${text}</a>`;
        }
        if (href.startsWith('#')) {
          return `<a href="${esc(href)}"${t}>${text}</a>`;
        }
        // Local note/asset link.
        const [pathPart, anchor] = splitOnce(href, '#');
        const raw = decodeURIComponentSafe(pathPart);
        const dst = ctx.resolve(raw);
        if (dst) {
          const anchorAttr = anchor ? ` data-anchor="${esc(anchor)}"` : '';
          return `<a class="internal-link" href="#" data-path="${esc(dst)}"${anchorAttr}${t}>${text}</a>`;
        }
        return `<a class="internal-link unresolved" href="#" data-raw="${esc(raw)}" data-unresolved="1"${t || ' title="Missing note"'}>${text}</a>`;
      },
      image({ href, text }) {
        const ctx = currentCtx();
        const raw = decodeURIComponentSafe(href);
        if (/^https?:\/\//i.test(href)) {
          return `<img src="${esc(href)}" alt="${esc(text)}" loading="lazy" />`;
        }
        const dst = ctx.resolve(raw) ?? raw;
        return assetImg(ctx, dst, text, text || raw);
      },
    },
  });
  for (const ext of extra ?? []) m.use(ext);
  return m;
}

interface MarkedTrieNode {
  marked?: Marked;
  next: WeakMap<MarkedExtension, MarkedTrieNode>;
}

let baseMarked: Marked | null = null;
const markedByUseArray = new WeakMap<MarkedExtension[], Marked>();
const markedTrieRoot: MarkedTrieNode = { next: new WeakMap() };

function getMarked(use?: MarkedExtension[]): Marked {
  if (!use || use.length === 0) {
    return (baseMarked ??= createMarked());
  }
  const arrayHit = markedByUseArray.get(use);
  if (arrayHit) return arrayHit;
  let node = markedTrieRoot;
  for (let i = 0; i < use.length; i++) {
    const ext = use[i];
    let child = node.next.get(ext);
    if (!child) {
      child = { next: new WeakMap() };
      node.next.set(ext, child);
    }
    node = child;
  }
  const inst = (node.marked ??= createMarked(use));
  markedByUseArray.set(use, inst);
  return inst;
}

// ```` ```rust src/retry.rs ```` / ```` ```ts title="a.ts" ```` / ```` ```py:tool.py ````.
const FENCE_TITLE = /(?:^|\s)(?:title|file(?:name)?)=(?:"([^"]+)"|'([^']+)'|(\S+))/i;
const FENCE_FILE = /^[\w@~./-]*[\w@-]\.[A-Za-z0-9]{1,10}$/;

/** Language tag + optional file name from a fence info string. */
export function parseFenceInfo(info: string): { tag: string | null; file: string | null } {
  const raw = info.trim();
  if (!raw) return { tag: null, file: null };
  const titled = FENCE_TITLE.exec(raw);
  const [first, ...rest] = raw.split(/\s+/);
  let tag: string | null = first.includes('=') ? null : first;
  let file = titled ? (titled[1] ?? titled[2] ?? titled[3] ?? null) : null;
  if (tag && tag.includes(':')) {
    const at = tag.indexOf(':');
    file ??= tag.slice(at + 1) || null;
    tag = tag.slice(0, at) || null;
  }
  if (!file) file = rest.find((t) => FENCE_FILE.test(t)) ?? null;
  // A bare file name as the whole info string (```` ```retry.rs ````).
  if (tag && !file && FENCE_FILE.test(tag) && tag.includes('.')) {
    file = tag;
    tag = tag.split('.').pop() ?? null;
  }
  return { tag: tag && /^[\w+#.-]+$/.test(tag) ? tag.toLowerCase() : null, file };
}

/** A chat fence: whole-block highlight, one span per line (see `codeLines`). */
function chatCode(text: string, info: string): string {
  const { tag, file } = parseFenceInfo(info);
  const body = text.replace(/\n$/, '');
  const known = canonicalLang(tag) ?? (file ? langFromPath(file) : null);
  const lang = known ?? (tag ? null : autoLang(body));
  const lines = highlightLines(body, lang);
  // Lines are blocks (no `\n` between them: in a `pre`, a newline between two
  // block spans would render as an extra blank line); copy re-joins them.
  const html = lines.map((l) => `<span class="cl">${l}</span>`).join('');
  const label = tag ?? lang;
  const langCls = label && /^[\w+#.-]+$/.test(label) ? ` language-${label}` : '';
  const title = file ? ` title="${esc(file)}"` : '';
  return `<pre><code class="hljs${langCls}"${title}>${html}</code></pre>\n`;
}

function splitOnce(s: string, sep: string): [string, string | null] {
  const i = s.indexOf(sep);
  return i === -1 ? [s, null] : [s.slice(0, i), s.slice(i + 1)];
}

function decodeURIComponentSafe(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

/** Post-sanitize hook: give inline `#tag` chips keyboard button semantics on
 *  the already-parsed DOM tree (one DOMParser pass). */
export function postProcessVaultHtml(body: HTMLElement): void {
  for (const el of Array.from(body.querySelectorAll('span.tag[data-tag]'))) {
    el.setAttribute('role', 'button');
    el.setAttribute('tabindex', '0');
  }
}

/** Render a note body (raw markdown WITHOUT frontmatter) to sanitized HTML. */
export function renderNote(md: string, ctx: RenderCtx): string {
  return sanitizeHtml(renderNoteUnsanitized(md, ctx), postProcessVaultHtml);
}

/** The DOM-free half of {@link renderNote} — markdown parse + highlight, NOT
 *  yet sanitized. `noteRender.worker.ts` runs this off the main thread (a
 *  worker has no `DOMParser`); the caller MUST pass the result through
 *  `sanitizeHtml` before it reaches the DOM. */
export function renderNoteUnsanitized(md: string, ctx: RenderCtx): string {
  void ensureHljs(); // fire the lazy load; re-render picks it up
  const cleaned = stripComments(md);
  const marked = getMarked(ctx.use);
  const prev = activeCtx;
  activeCtx = ctx;
  try {
    return marked.parse(cleaned, { async: false }) as string;
  } finally {
    activeCtx = prev;
  }
}
