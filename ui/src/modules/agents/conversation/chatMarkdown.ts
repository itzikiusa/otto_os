// The chat's markdown: the vault renderer (marked GFM + allowlist sanitizer,
// lib/render/markdown.ts) with chat-only extensions, then the code-block chrome.
//   • file references — `crates/x/src/retry.rs:88` in prose or in a code span
//     (and a bare `retry.rs` code span with a known extension) — become
//     `a.file-ref[data-path][data-anchor=line][data-auto=1]`, verified in batch
//     by Markdown.svelte via `POST /api/v1/fs/resolve`;
//   • GitHub pull-request / issue URLs autolinked as `owner/repo#123` chips;
//     an issue keyword followed by `#123` becomes a `ref-chip` the host resolves against the
//     session's repo remote;
//   • fenced code is highlighted as one block, line by line (`codeLines`).
// Everything here is a STRING transform, so the md cache keeps one string per
// block and the rendering stays unit-testable in node (no DOM).
import type { MarkedExtension, Tokens } from 'marked';
import { renderNote, type RenderCtx } from '../../../lib/render/markdown.ts';
import { decorateCodeBlocks } from './codeBlocks.ts';
import { escapeHtml } from '../../../lib/html.ts';
import { fileUriToPath } from '../../../lib/fileUri.ts';
import { applyHtmlBlockDirections } from '../../../lib/textDirection.ts';
import {
  KNOWN_EXTENSIONLESS_NAMES,
  KNOWN_FILE_EXTS,
  hasFileExtParentSegment,
  looksLikeNonPath,
  splitLocation as splitPathLocation,
} from '../../../lib/pathLinks/resolve.ts';
import { resolveEmojiShortcode } from '../../../lib/emojiShortcodes.ts';
import { ALLOWED_TAGS } from '../../../lib/sanitize.ts';

const esc = escapeHtml;
const LOCAL_IMG_EXT = /\.(?:png|jpe?g|gif|webp|svg|avif|bmp)$/i;

function parseFileUrl(href: string): FileRef | null {
  const trimmed = href.trim();
  if (!/^file:\/\//i.test(trimmed)) return null;
  const hashMatch = /#L(\d+)(?:-L(\d+)|[:C](\d+))?$/i.exec(trimmed);
  const rawPath = fileUriToPath(trimmed);
  if (!rawPath || (!rawPath.startsWith('/') && !/^[A-Za-z]:\//.test(rawPath))) return null;
  const loc = splitLocation(rawPath);
  if (loc.line == null && hashMatch) {
    const ln = Number(hashMatch[1]);
    const endLn = hashMatch[2] ? Number(hashMatch[2]) : undefined;
    const col = hashMatch[3] ? Number(hashMatch[3]) : null;
    const ref: FileRef = {
      path: loc.path,
      line: Number.isFinite(ln) ? ln : null,
      col: col != null && Number.isFinite(col) ? col : null,
    };
    if (endLn != null && Number.isFinite(endLn)) ref.endLine = endLn;
    return ref;
  }
  return loc;
}

const LOC_SRC =
  '(?::\\d+(?::\\d+)?(?:-\\d+(?::\\d+)?)?|#L\\d+(?:-L\\d+|[C:]\\d+)?|\\(\\d+(?:,\\s*\\d+)?\\))';

// A path in prose: a directory part and a file extension (starting with a
// letter, so "1/2.5" and "and/or" are not paths), then an optional location.
const PROSE_PATH = new RegExp(
  `(?<![\\w@.+/:~#\\\\-])(?:~\\/|\\.{1,2}\\/|\\/)?[\\w@+.-][\\w@.+-]*(?:\\/[\\w@.+-]+)+\\.[A-Za-z][A-Za-z0-9]{0,9}${LOC_SRC}?(?![\\w/])`,
);
const PROSE_PATH_G = new RegExp(PROSE_PATH.source, 'g');

export interface FileRef {
  path: string;
  line: number | null;
  col: number | null;
  endLine?: number;
}

/** Split `path:line:col` / `path:line-endLine` / `path#L12-L34` / `path(12,34)` into its parts. */
export function splitLocation(raw: string): FileRef {
  const parsed = splitPathLocation(raw);
  const out: FileRef = {
    path: parsed.path,
    line: parsed.line ?? null,
    col: parsed.col ?? null,
  };
  if (parsed.endLine !== undefined) out.endLine = parsed.endLine;
  return out;
}

const ROOTED_PREFIX = /^(?:~\/|\.{1,2}\/|\/)/;
const CODE_PATH_NO_SPACE = new RegExp(`^(?:~\\/|\\.{1,2}\\/|\\/)?[\\w@.+-]+(?:\\/[\\w@.+-]+)*${LOC_SRC}?$`);
const CODE_PATH_ROOTED_SPACED = new RegExp(`^(?:~\\/|\\.{1,2}\\/|\\/)[^\\n\\r\\t<>"'|;&\\x00]+${LOC_SRC}?$`);

/** The file a code span names, if it names one: a path with a directory and
 *  an extension, a rooted path with spaces (e.g. `/Users/.../Application Support/.../a.png`),
 *  or a bare file name with a known extension. Rejects intermediate file-ext
 *  slash lists (`Icon.svelte/VirtualList/.../keys.ts`) and prose alternatives. */
export function codeSpanFile(text: string): FileRef | null {
  const t = text.trim();
  if (!t || t.length > 512) return null;
  const hasSpace = /\s/.test(t);
  if (hasSpace) {
    // Spaces are allowed ONLY inside explicitly rooted paths (`/…`, `~/…`, `./…`, `../…`).
    if (!ROOTED_PREFIX.test(t) || !CODE_PATH_ROOTED_SPACED.test(t)) return null;
  }
  // A folder printed with its trailing slash (`marketing/videos/tour/`).
  if (t.endsWith('/')) {
    if (!hasSpace && !/^(?:~\/|\.{1,2}\/|\/)?[\w@.+-]+(?:\/[\w@.+-]+)*\/$/.test(t)) return null;
    if (looksLikeNonPath(t) || hasFileExtParentSegment(t)) return null;
    return { path: t, line: null, col: null };
  }
  if (!hasSpace && !CODE_PATH_NO_SPACE.test(t)) return null;
  const ref = splitLocation(t);
  if (!ref.path || looksLikeNonPath(ref.path) || hasFileExtParentSegment(ref.path)) return null;
  const name = ref.path.split('/').pop() ?? '';
  if (KNOWN_EXTENSIONLESS_NAMES.has(name)) return ref;
  const ext = /\.([A-Za-z][A-Za-z0-9]{0,9})$/.exec(name)?.[1];
  if (!ext) return null;
  if (ref.path.includes('/')) {
    return hasSpace ? (KNOWN_FILE_EXTS.has(ext.toLowerCase()) ? ref : null) : ref;
  }
  return KNOWN_FILE_EXTS.has(ext.toLowerCase()) ? ref : null;
}

/** Parse an explicit relative markdown link destination like
 *  `[label](crates/foo/bar.rs#L12-L34)` into a FileRef. */
function parseRelativeMarkdownLink(href: string): FileRef | null {
  const t = href.trim();
  if (!t || t.startsWith('#') || t.startsWith('//') || /^[a-z][a-z\d+.-]*:/i.test(t)) return null;
  let decoded = t;
  try {
    decoded = decodeURI(t);
  } catch {
    /* keep raw */
  }
  const ref = splitLocation(decoded);
  if (!ref.path || looksLikeNonPath(ref.path) || hasFileExtParentSegment(ref.path)) return null;
  if (ref.path.endsWith('/')) return ref;
  const name = ref.path.split('/').pop() ?? '';
  if (KNOWN_EXTENSIONLESS_NAMES.has(name)) return ref;
  const ext = /\.([A-Za-z][A-Za-z0-9]{0,9})$/.exec(name)?.[1];
  if (!ext) return null;
  if (ref.path.includes('/') || KNOWN_FILE_EXTS.has(ext.toLowerCase())) return ref;
  return null;
}

function fileRefHtml(ref: FileRef, inner: string, code: boolean, auto = true): string {
  const loc =
    ref.line != null
      ? ref.endLine != null
        ? `${ref.line}-${ref.endLine}`
        : `${ref.line}${ref.col != null ? `:${ref.col}` : ''}`
      : '';
  const anchor = loc ? ` data-anchor="${loc}"` : '';
  const autoAttr = auto ? ' data-unresolved="1"' : '';
  const title = `Open ${ref.path}${loc ? ` at line ${ref.line}` : ''}`;
  return `<a class="file-ref${code ? ' code' : ''}" data-path="${esc(ref.path)}"${anchor}${autoAttr} title="${esc(title)}">${inner}</a>`;
}

// github.com/<owner>/<repo>/(pull|issues)/<n>[…]
const GH_REF = /^https?:\/\/github\.com\/([\w.-]+)\/([\w.-]+)\/(pull|issues)\/(\d+)(?:[/?#].*)?$/i;

/** `owner/repo#123` for a GitHub pull-request / issue URL, else null. */
export function githubRef(url: string): { owner: string; repo: string; kind: 'pr' | 'issue'; n: number } | null {
  const m = GH_REF.exec(url.trim());
  return m ? { owner: m[1], repo: m[2], kind: m[3].toLowerCase() === 'pull' ? 'pr' : 'issue', n: Number(m[4]) } : null;
}

const ISSUE_REF_START_RE = /(?<![\w./@:-])(?:([\w-]+)\/([\w.-]+)#(\d+)|((?:pull[ \t]+request|PR|issue|fixes|closes|resolves|refs)[ \t]*|GH-)#(\d+))\b(?![\w-])/i;

export function githubRepoUrl(remote: string | null | undefined): string | null {
  // Match the same GitHub remote formats as ConversationView's issue resolver.
  const match = /^(?:(?:https?|ssh|git):\/\/(?:[^/@]+@)?|[^/@]+@)?github\.com[:/]([\w.-]+)\/([\w.-]+?)(?:\.git)?\/?$/i.exec(remote?.trim() ?? '');
  return match ? `https://github.com/${match[1]}/${match[2]}` : null;
}
const HTML_TAG_RE = /^<\/?([a-z][a-z0-9-]*)/i;

export const chatMarkedExtension: MarkedExtension = {
  extensions: [
    {
      name: 'chatFileRef',
      level: 'inline',
      start(src: string) {
        // O(1) prefilter: PROSE_PATH requires both a directory slash and a file-extension dot.
        if (!src.includes('/') || !src.includes('.')) return undefined;
        PROSE_PATH_G.lastIndex = 0;
        for (let m = PROSE_PATH_G.exec(src); m; m = PROSE_PATH_G.exec(src)) {
          const ref = splitLocation(m[0]);
          if (!hasFileExtParentSegment(ref.path) && !looksLikeNonPath(ref.path)) {
            return m.index;
          }
        }
        return undefined;
      },
      tokenizer(src: string) {
        const m = PROSE_PATH.exec(src);
        if (!m || m.index !== 0) return undefined;
        const raw = m[0];
        const ref = splitLocation(raw);
        if (hasFileExtParentSegment(ref.path) || looksLikeNonPath(ref.path)) return undefined;
        return { type: 'chatFileRef', raw, ref };
      },
      renderer(token) {
        const { raw, ref } = token as unknown as { raw: string; ref: FileRef };
        return fileRefHtml(ref, esc(raw), false, true);
      },
    },
    {
      name: 'chatIssueRef',
      level: 'inline',
      start(src: string) {
        if (!src.includes('#')) return undefined;
        const m = ISSUE_REF_START_RE.exec(src);
        return m ? m.index : undefined;
      },
      tokenizer(src: string) {
        if (this.lexer.state.inLink) return undefined;
        const m = ISSUE_REF_START_RE.exec(src);
        if (!m || m.index !== 0) return undefined;
        return { type: 'chatIssueRef', raw: m[0], owner: m[1], repo: m[2], n: m[3] ?? m[5], prefix: m[4] };
      },
      renderer(token) {
        const { raw, owner, repo, n, prefix } = token as unknown as {
          raw: string; owner?: string; repo?: string; n: string; prefix?: string;
        };
        if (owner && repo) {
          return `<a class="ref-chip issue" href="https://github.com/${esc(owner)}/${esc(repo)}/issues/${n}">${esc(raw)}</a>`;
        }
        const kind = /^(?:PR|pull[ \t]+request)\b/i.test(prefix ?? '') ? 'pr' : 'issue';
        return `${esc(prefix ?? '')}<a class="ref-chip ${kind}" data-raw="${n}" title="Pull request or issue #${n}">#${n}</a>`;
      },
    },
  ],
  renderer: {
    // Raw HTML in agent prose: `Vec<String>` or `<name>` is text the sanitizer
    // would unwrap into nothing, so only tags it keeps (`<br>`, `<details>`…)
    // and comments stay HTML; anything else is shown as written.
    html({ text }: Tokens.HTML | Tokens.Tag) {
      const t = text.trim();
      const tag = HTML_TAG_RE.exec(t)?.[1]?.toLowerCase();
      return t.startsWith('<!--') || (tag && ALLOWED_TAGS.has(tag)) ? false : esc(text);
    },
    codespan({ text }: Tokens.Codespan) {
      const ref = codeSpanFile(text);
      if (!ref) return false;
      return fileRefHtml(ref, `<code>${esc(text)}</code>`, true, true);
    },
    image({ href, text }: Tokens.Image) {
      const fileRef = parseFileUrl(href);
      const localPath = fileRef?.path ?? ((href.startsWith('/') || href.startsWith('~/')) && LOCAL_IMG_EXT.test(href) ? href : null);
      if (!localPath) return false;
      const alt = text || localPath.split('/').pop() || 'Image';
      return `<img class="chat-local-img" data-asset="${esc(localPath)}" alt="${esc(alt)}" title="${esc(localPath)}" loading="lazy" />`;
    },
    link({ href, tokens }: Tokens.Link) {
      const fileRef = parseFileUrl(href) ?? parseRelativeMarkdownLink(href);
      if (fileRef) {
        const text = tokens?.map((t) => ('raw' in t ? t.raw : '')).join('').trim() ?? '';
        if (LOCAL_IMG_EXT.test(fileRef.path) && /^file:\/\//i.test(href.trim())) {
          const alt = text || fileRef.path.split('/').pop() || 'Image';
          return `<img class="chat-local-img" data-asset="${esc(fileRef.path)}" alt="${esc(alt)}" title="${esc(fileRef.path)}" loading="lazy" />`;
        }
        const label = text || fileRef.path.split('/').pop() || fileRef.path;
        return fileRefHtml(fileRef, esc(label), false, false);
      }
      const gh = githubRef(href);
      if (!gh) return false;
      const text = tokens?.map((t) => ('raw' in t ? t.raw : '')).join('') ?? '';
      // Only an autolink (the text IS the URL) becomes a chip; a written label wins.
      if (text && text.trim() !== href.trim()) return false;
      const label = `${gh.owner}/${gh.repo}#${gh.n}`;
      return `<a class="ref-chip ${gh.kind}" href="${esc(href)}" target="_blank" rel="noopener noreferrer" title="${gh.kind === 'pr' ? 'Pull request' : 'Issue'} ${esc(label)}">${esc(label)}</a>`;
    },
  },
};

/** Agent replies only (Markdown.svelte's `emoji`): GitHub `:shortcode:`s in
 *  prose become emoji; code, URLs, `\:escapes` and unknown names stay literal. */
export const chatEmojiExtension: MarkedExtension = {
  extensions: [
    {
      name: 'chatEmojiShortcode',
      level: 'inline',
      start(src: string) {
        const m = /(?<![\\/\w]):[a-z0-9_+-]{1,40}:(?![/\w])/.exec(src);
        return m ? m.index : undefined;
      },
      tokenizer(src: string) {
        const m = /^:([a-z0-9_+-]{1,40}):(?![/\w])/.exec(src);
        const emoji = m ? resolveEmojiShortcode(m[1]) : null;
        if (!m || !emoji) return undefined;
        return { type: 'chatEmojiShortcode', raw: m[0], emoji, shortcode: m[1] };
      },
      renderer(token) {
        const { emoji, shortcode } = token as unknown as { emoji: string; shortcode: string };
        return `<span class="chat-emoji" title=":${esc(shortcode)}:">${emoji}</span>`;
      },
    },
  ],
};

// Plain (escaped, untagged) tool output: URLs and file references become
// links — "panicked at crates/otto-net/src/retry.rs:88:9" opens the file there.
const OUT_LINK = new RegExp(`(https?:\\/\\/[^\\s<>"'\\\`]+)|(${PROSE_PATH.source})`, 'g');

/** Linkify ESCAPED plain text (a command's output). Tags are never produced
 *  inside tags: the input has none. */
export function linkifyOutput(escaped: string): string {
  if (escaped.length > 256 * 1024 || escaped.includes('<')) return escaped;
  return escaped.replace(OUT_LINK, (m: string, url: string | undefined, path: string | undefined) => {
    if (url) {
      const clean = url.split(/&(?:lt|gt|quot|#39);/)[0].replace(/[.,;:!?)\]]+$/, '');
      const rest = url.slice(clean.length);
      return `<a class="out-link" href="${clean}" rel="noopener noreferrer">${clean}</a>${rest}`;
    }
    if (path) {
      const ref = splitLocation(path);
      if (hasFileExtParentSegment(ref.path) || looksLikeNonPath(ref.path)) return m;
      return fileRefHtml(ref, path, false, true);
    }
    return m;
  });
}

const ctx: RenderCtx = { resolve: () => null, assetUrl: () => null, codeLines: true, use: [chatMarkedExtension] };
const emojiCtx: RenderCtx = { ...ctx, use: [chatMarkedExtension, chatEmojiExtension] };

// Anchors without an href are not focusable; the chat's own reference links
// get a tab stop and a link role here (after the sanitizer, our own markup —
// text is escaped, so only real tags match).
const REF_OPEN = /<a class="(file-ref|ref-chip)/g;
// Auto-detected file links carry `data-unresolved="1"` through the sanitizer
// (which allowlists `data-unresolved`) and are promoted to `data-auto="1"`
// here so Markdown.svelte verifies and demotes non-existent ones in one batch.
const AUTO_PROMOTE = / data-unresolved="1"/g;
// External links lose `target=_blank` (the sanitizer adds it): the chat opens
// them itself — the system browser, or Otto's with ⌥ — and App.svelte's
// global `_blank` handler would open them a second time.
const BLANK = / target="_blank"/g;

/** User messages remain literal, including quotes. Only recognized inline
 *  code references become links, through the same verifier as agent replies. */
export function renderQuotedPaths(text: string): string {
  if (text.length > 256 * 1024) return esc(text);
  let result = '';
  let start = 0;
  for (const match of text.matchAll(/(?<!`)`([^`\n]+)`(?!`)/g)) {
    const ref = codeSpanFile(match[1]);
    if (!ref) continue;
    result += esc(text.slice(start, match.index)) + fileRefHtml(ref, esc(match[0]), false);
    start = match.index + match[0].length;
  }
  return (result + esc(text.slice(start))).replace(REF_OPEN, '<a tabindex="0" role="link" class="$1').replace(AUTO_PROMOTE, ' data-auto="1"');
}

/** Render one block of chat prose to sanitized, decorated, BiDi-isolated HTML;
 *  `emoji` expands `:shortcode:`s (agent replies, once the table has loaded). */
export function renderChatMarkdown(md: string, emoji = false): string {
  const html = renderNote(md, emoji ? emojiCtx : ctx);
  const decorated = decorateCodeBlocks(html)
    .replace(REF_OPEN, '<a tabindex="0" role="link" class="$1')
    .replace(AUTO_PROMOTE, ' data-auto="1"')
    .replace(BLANK, '');
  return applyHtmlBlockDirections(decorated);
}
