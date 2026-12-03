// Incremental streaming splitter for `Markdown.svelte`: cuts the completed
// top-level blocks (`blocks`, each rendered once while the answer streams)
// from the active trailing paragraph or open code fence (`tail`, re-rendered
// on every delta). `blocks.join('') + tail === md`.
//
// Maintains an incremental cursor (`settledOffset` + `settledBlocks`) so
// streaming appends scan only from the last unsettled block boundary instead
// of rescanning the entire message from byte 0 on every delta, and renders
// open unfinished code fences as lightweight escaped HTML until closed.

const REF_DEF_OR_FOOTNOTE_RE = /(?:^\s*\[[^\]^]+\]:|\[\^[^\]]+\])/m;
// A fence is indented 0–3 spaces (4 is an indented code block), and a backtick
// fence's info string holds no backtick (``` ```foo``` ``` is inline code).
const FENCE_RE = /^ {0,3}(```+|~~~+)(.*)$/;
// Container HTML blocks a person writes across blank lines (<details>, <div>…):
// opened on lines that start with a tag (so a `<div>` in prose never counts; a
// self-closing `<div />` opens nothing), closed by a closing tag anywhere on a line.
const HTML_OPEN_RE = /<(?:details|div|section|table|blockquote|figure|dl)\b[^>]*(?<!\/)>/gi;
const HTML_CLOSE_RE = /<\/(?:details|div|section|table|blockquote|figure|dl)\s*>/gi;

export interface OpenFenceSpan {
  /** Byte offset of the opening fence line relative to `tail`. */
  start: number;
  /** Info string after the opening fence markers (e.g. `ts`). */
  lang: string;
  /** Byte offset of the code body relative to `tail` (after the opening line's `\n`, or `tail.length`). */
  bodyStart: number;
}

export interface StreamingMdSplit {
  blocks: string[];
  tail: string;
  openFence?: OpenFenceSpan | null;
}

export interface StreamingMdCursor {
  settledOffset: number;
  settledBlocks: string[];
  checkedRefOffset: number;
  hasRefDef: boolean;
  prevMd: string;
  /** Total characters scanned across calls (for diagnostics/tests). */
  scannedChars: number;
}

export function createStreamingMdCursor(): StreamingMdCursor {
  return {
    settledOffset: 0,
    settledBlocks: [],
    checkedRefOffset: 0,
    hasRefDef: false,
    prevMd: '',
    scannedChars: 0,
  };
}

function escapeHtml(raw: string): string {
  return raw
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

/** Lightweight escaped HTML for an unfinished streaming code fence (avoids
 *  running `marked` + `hljs` + sanitizer on every token until the fence closes). */
export function renderOpenFenceHtml(lang: string, code: string): string {
  const safeCode = escapeHtml(code);
  const trimmedLang = lang.trim().split(/\s+/)[0] ?? '';
  if (trimmedLang) {
    return `<div class="code-block streaming-fence"><div class="code-head"><span class="code-lang">${escapeHtml(trimmedLang)}</span></div><pre><code>${safeCode}</code></pre></div>`;
  }
  return `<pre class="streaming-fence"><code>${safeCode}</code></pre>`;
}

function scanStreamingTail(
  md: string,
  startOffset: number,
  outBlocks: string[],
  allowCuts: boolean,
): { lastCut: number; openFence: OpenFenceSpan | null } {
  let openFence: string | null = null;
  let openFenceStart = -1;
  let openFenceLang = '';
  let openFenceBodyStart = -1;
  let htmlDepth = 0;
  let lastCut = startOffset;
  let pos = startOffset;

  while (pos < md.length) {
    const nl = md.indexOf('\n', pos);
    const lineEnd = nl === -1 ? md.length : nl;
    const rawLine = md.slice(pos, lineEnd);
    const trimmed = rawLine.trimStart();

    const fence = FENCE_RE.exec(rawLine);
    if (fence && !(fence[1][0] === '`' && fence[2].includes('`'))) {
      const marker = fence[1];
      if (!openFence) {
        openFence = marker;
        openFenceStart = pos;
        openFenceLang = fence[2];
        openFenceBodyStart = nl === -1 ? md.length : nl + 1;
      } else if (marker[0] === openFence[0] && marker.length >= openFence.length && fence[2].trim() === '') {
        openFence = null;
        openFenceStart = -1;
        openFenceLang = '';
        openFenceBodyStart = -1;
      }
    } else if (!openFence && (htmlDepth > 0 || /^ {0,3}</.test(rawLine))) {
      const opens = /^ {0,3}</.test(rawLine) ? (rawLine.match(HTML_OPEN_RE)?.length ?? 0) : 0;
      htmlDepth = Math.max(0, htmlDepth + opens - (rawLine.match(HTML_CLOSE_RE)?.length ?? 0));
    } else if (allowCuts && !openFence && !htmlDepth && trimmed === '' && pos > 0) {
      // Blank line outside any open fence: no cut when the next line continues
      // a list (an indented line, or the next item of a loose list) or a table.
      const nextStart = nl === -1 ? md.length : nl + 1;
      const nextNl = md.indexOf('\n', nextStart);
      const nextLine = md.slice(nextStart, nextNl === -1 ? md.length : nextNl);
      if (nextLine.length > 0 && !/^(?: {2,}|\t|\||(?:[-*+]|\d+[.)])\s)/.test(nextLine)) {
        outBlocks.push(md.slice(lastCut, nextStart));
        lastCut = nextStart;
      }
    }

    if (nl === -1) break;
    pos = nl + 1;
  }

  return {
    lastCut,
    openFence:
      openFence !== null
        ? {
            start: openFenceStart - lastCut,
            lang: openFenceLang,
            bodyStart: openFenceBodyStart - lastCut,
          }
        : null,
  };
}

/** Incrementally advance `cursor` on a growing streaming markdown string,
 *  scanning only from `cursor.settledOffset` instead of byte 0. */
export function advanceStreamingMarkdown(md: string, cursor: StreamingMdCursor): StreamingMdSplit {
  if (md.length < 320) {
    cursor.settledOffset = 0;
    cursor.settledBlocks = [];
    cursor.checkedRefOffset = 0;
    cursor.hasRefDef = false;
    cursor.prevMd = md;
    cursor.scannedChars += md.length;
    const { openFence } = scanStreamingTail(md, 0, [], false);
    return { blocks: [], tail: md, openFence };
  }

  const isAppend = cursor.prevMd.length > 0 && md.length >= cursor.prevMd.length && md.startsWith(cursor.prevMd);
  if (!isAppend) {
    cursor.settledOffset = 0;
    cursor.settledBlocks = [];
    cursor.checkedRefOffset = 0;
    cursor.hasRefDef = false;
  }

  if (!cursor.hasRefDef) {
    let refScanStart = 0;
    if (isAppend && cursor.checkedRefOffset > 0) {
      const prevNl = md.lastIndexOf('\n', Math.max(0, cursor.checkedRefOffset - 1));
      refScanStart = prevNl === -1 ? 0 : prevNl + 1;
    }
    if (REF_DEF_OR_FOOTNOTE_RE.test(md.slice(refScanStart))) {
      cursor.hasRefDef = true;
    }
    cursor.checkedRefOffset = md.length;
  }
  cursor.prevMd = md;

  if (cursor.hasRefDef) {
    cursor.settledOffset = 0;
    cursor.settledBlocks = [];
    return { blocks: [], tail: md, openFence: null };
  }

  const startOffset = cursor.settledOffset;
  cursor.scannedChars += md.length - startOffset;
  const { lastCut, openFence } = scanStreamingTail(md, startOffset, cursor.settledBlocks, true);
  cursor.settledOffset = lastCut;
  return {
    blocks: cursor.settledBlocks,
    tail: md.slice(lastCut),
    openFence,
  };
}

export function splitStreamingMarkdown(md: string): StreamingMdSplit {
  // Short blocks or documents using reference-style links/footnotes render in
  // one pass so cross-paragraph link definitions always resolve.
  if (md.length < 320 || REF_DEF_OR_FOOTNOTE_RE.test(md)) {
    const { openFence } = scanStreamingTail(md, 0, [], false);
    return { blocks: [], tail: md, openFence };
  }

  const blocks: string[] = [];
  const { lastCut, openFence } = scanStreamingTail(md, 0, blocks, true);
  return { blocks, tail: md.slice(lastCut), openFence };
}

export interface StreamingRenderParts {
  blocks: string[];
  openFence: { lang: string; code: string } | null;
}

export interface StreamingBlocksRenderer {
  (md: string): string[];
  /** Structured streaming blocks: settled HTML blocks plus any open code fence
   *  kept as plain text so callers can append to a stable text node without
   *  re-escaping or reparsing growing code HTML on every delta. */
  parts(md: string): StreamingRenderParts;
  /** The answer is done: its streamed blocks when together they are `whole`
   *  (so their DOM stays), else `[whole]`. The memo is let go either way. */
  finish(md: string, whole: string): string[];
}

/** Per-block html for one streaming answer: a settled block renders once (and
 *  keeps the same html string while its source is unchanged), the open tail
 *  on every call. Uses an incremental cursor so appends only scan past the
 *  last settled block, and renders open unfinished code fences as lightweight
 *  escaped HTML until closed. */
export function streamingBlocksRenderer(render: (md: string) => string): StreamingBlocksRenderer {
  let cursor = createStreamingMdCursor();
  let memo: { md: string; html: string }[] = [];
  let cachedBeforeFenceMd = '';
  let cachedBeforeFenceHtml = '';

  const renderTail = (tail: string, openFence: OpenFenceSpan | null | undefined): string => {
    if (!openFence) return render(tail);
    const before = openFence.start > 0 ? tail.slice(0, openFence.start) : '';
    let beforeHtml = '';
    if (before) {
      if (before !== cachedBeforeFenceMd) {
        cachedBeforeFenceMd = before;
        cachedBeforeFenceHtml = render(before);
      }
      beforeHtml = cachedBeforeFenceHtml;
    }
    const code = tail.slice(openFence.bodyStart);
    return beforeHtml + renderOpenFenceHtml(openFence.lang, code);
  };

  const next = ((md: string): string[] => {
    const { blocks, tail, openFence } = advanceStreamingMarkdown(md, cursor);
    const out = blocks.map((b, i) => {
      if (memo[i]?.md !== b) memo[i] = { md: b, html: render(b) };
      return memo[i].html;
    });
    memo = memo.slice(0, blocks.length);
    if (tail) out.push(renderTail(tail, openFence));
    return out;
  }) as StreamingBlocksRenderer;

  next.parts = (md: string): StreamingRenderParts => {
    const { blocks, tail, openFence } = advanceStreamingMarkdown(md, cursor);
    const out = blocks.map((b, i) => {
      if (memo[i]?.md !== b) memo[i] = { md: b, html: render(b) };
      return memo[i].html;
    });
    memo = memo.slice(0, blocks.length);
    if (!tail) return { blocks: out, openFence: null };
    if (!openFence) {
      out.push(render(tail));
      return { blocks: out, openFence: null };
    }
    const before = openFence.start > 0 ? tail.slice(0, openFence.start) : '';
    if (before) {
      if (before !== cachedBeforeFenceMd) {
        cachedBeforeFenceMd = before;
        cachedBeforeFenceHtml = render(before);
      }
      out.push(cachedBeforeFenceHtml);
    }
    const trimmedLang = openFence.lang.trim().split(/\s+/)[0] ?? '';
    return { blocks: out, openFence: { lang: trimmedLang, code: tail.slice(openFence.bodyStart) } };
  };

  next.finish = (md, whole) => {
    const { blocks, tail } = advanceStreamingMarkdown(md, cursor);
    const parts = blocks.map((b, i) => (memo[i]?.md === b ? memo[i].html : render(b)));
    if (tail) parts.push(render(tail));
    cursor = createStreamingMdCursor();
    memo = [];
    cachedBeforeFenceMd = '';
    cachedBeforeFenceHtml = '';
    return parts.join('') === whole ? parts : [whole];
  };
  return next;
}
