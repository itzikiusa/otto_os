// Tiny markdown renderer (headings, bold/italic, inline code, fenced code,
// links, lists, blockquotes, paragraphs). Output is HTML-escaped first, so it
// is safe to inject with {@html}.
//
// `renderMarkdownGfm` is the full-fidelity variant (GFM tables, task lists,
// nested lists) for document-style previews — agent reports, SKILL.md — run
// through the allowlist sanitizer so it is equally safe for {@html}.

import { marked } from 'marked';
import { sanitizeHtml } from './sanitize';
import { escapeHtml } from './html.ts';
import { createMdCache } from './mdCache.ts';

const GLOBAL_MD_CACHE_OPTS = {
  maxEntries: 400,
  maxChars: 1_500_000,
  maxEntryChars: 512 * 1024,
};

function renderMarkdownGfmUncached(md: string, breaks: boolean): string {
  try {
    // WebKit does not make overflow containers keyboard-focusable by default.
    // Add trusted attributes AFTER sanitizing, so wide code/tables can be
    // reached with Tab and scrolled with arrow keys without a pointer — on the
    // sanitizer's own tree (V10/SF-14: this used to serialize, re-parse and
    // re-serialize the whole document a second time).
    return sanitizeHtml(marked.parse(md, { async: false, gfm: true, breaks }) as string, addBlockFocus);
  } catch {
    return renderMarkdown(md);
  }
}

const gfmCache = createMdCache(
  (key) => renderMarkdownGfmUncached(key.slice(2), key.charCodeAt(0) === 49),
  GLOBAL_MD_CACHE_OPTS,
);

const tinyCache = createMdCache(renderMarkdownUncached, GLOBAL_MD_CACHE_OPTS);

/** GFM markdown → sanitized HTML (bounded LRU memoized). Never throws: a parse
 *  failure falls back to the escaped tiny renderer. `breaks` turns single
 *  newlines into `<br>` (agent reports, request docs, file previews written
 *  line-by-line). This is the one `marked` entry point for feature modules —
 *  they never call `marked` directly. */
export function renderMarkdownGfm(md: string, opts: { breaks?: boolean } = {}): string {
  const src = md ?? '';
  return gfmCache.get(`${opts.breaks ? 1 : 0}\0${src}`);
}

/** Drop cached markdown renders (for deterministic unit/perf tests). */
export function clearMarkdownCaches(): void {
  gfmCache.clear();
  tinyCache.clear();
}

/** Cache miss counters for deterministic perf guards and diagnostics. */
export function markdownCacheStats(): { gfmRenders: number; gfmSize: number; tinyRenders: number; tinySize: number } {
  return {
    gfmRenders: gfmCache.renders,
    gfmSize: gfmCache.size,
    tinyRenders: tinyCache.renders,
    tinySize: tinyCache.size,
  };
}

function addBlockFocus(body: HTMLElement): void {
  for (const block of body.querySelectorAll('pre, table')) block.setAttribute('tabindex', '0');
}

const esc = escapeHtml;

function inline(s: string): string {
  return s
    .replace(/`([^`]+)`/g, '<code>$1</code>')
    .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
    .replace(/__([^_]+)__/g, '<strong>$1</strong>')
    .replace(/\*([^*]+)\*/g, '<em>$1</em>')
    .replace(
      /\[([^\]]+)\]\((https?:[^)\s]+)\)/g,
      '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>',
    );
}

export function renderMarkdown(md: string): string {
  return tinyCache.get(md ?? '');
}

function renderMarkdownUncached(md: string): string {
  const lines = esc(md).split('\n');
  const out: string[] = [];
  let inCode = false;
  let listKind: 'ul' | 'ol' | null = null;
  let para: string[] = [];

  const flushPara = () => {
    if (para.length > 0) {
      out.push(`<p>${inline(para.join(' '))}</p>`);
      para = [];
    }
  };
  const closeList = () => {
    if (listKind) {
      out.push(`</${listKind}>`);
      listKind = null;
    }
  };

  for (const line of lines) {
    if (line.startsWith('```')) {
      flushPara();
      closeList();
      if (inCode) {
        out.push('</code></pre>');
        inCode = false;
      } else {
        out.push('<pre tabindex="0"><code>');
        inCode = true;
      }
      continue;
    }
    if (inCode) {
      out.push(`${line}\n`);
      continue;
    }

    const heading = line.match(/^(#{1,6})\s+(.*)$/);
    if (heading) {
      flushPara();
      closeList();
      const level = heading[1].length;
      out.push(`<h${level}>${inline(heading[2])}</h${level}>`);
      continue;
    }

    const ul = line.match(/^\s*[-*]\s+(.*)$/);
    const ol = line.match(/^\s*\d+\.\s+(.*)$/);
    if (ul || ol) {
      flushPara();
      const kind = ul ? 'ul' : 'ol';
      if (listKind !== kind) {
        closeList();
        out.push(`<${kind}>`);
        listKind = kind;
      }
      out.push(`<li>${inline((ul ?? ol)![1])}</li>`);
      continue;
    }

    if (line.startsWith('&gt;')) {
      flushPara();
      closeList();
      out.push(`<blockquote>${inline(line.slice(4).trim())}</blockquote>`);
      continue;
    }

    if (line.trim() === '') {
      flushPara();
      closeList();
      continue;
    }

    para.push(line.trim());
  }
  flushPara();
  closeList();
  if (inCode) out.push('</code></pre>');
  return out.join('');
}
