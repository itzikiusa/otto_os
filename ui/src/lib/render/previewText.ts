// Text helpers behind the file previews (the Workbench preview pane, the shared
// FilePreview used by the IDE and Threads): JSON error positions, SVG data
// URLs, the CSV/TSV table parse, and the sandboxed HTML frame document.
// Import-free so unit tests and the Workbench's kinds.ts load it directly.

import { safeJsonParseResult } from '../safeJson.ts';

/** 1-based line/column of a 0-based character offset in `text`. */
export function lineColAt(text: string, offset: number): { line: number; col: number } {
  const o = Math.max(0, Math.min(offset, text.length));
  let line = 1;
  let last = -1;
  for (let i = 0; i < o; i++) {
    if (text.charCodeAt(i) === 10) {
      line++;
      last = i;
    }
  }
  return { line, col: o - last };
}

export interface JsonParse {
  ok: boolean;
  value?: unknown;
  error?: string;
  line?: number;
  col?: number;
}

/** `JSON.parse` with a readable error position. Engines disagree on the
 *  message: V8 says "at position N" (newer ones "(line L column C)"), WebKit
 *  says nothing — so fall back to scanning for the first offending spot. */
export function parseJsonWithPos(text: string): JsonParse {
  if (!text.trim()) return { ok: false, error: 'Empty document' };
  const res = safeJsonParseResult<unknown>(text);
  if (res.ok) return { ok: true, value: res.value };
  const e = res.error;
  const msg = e instanceof Error ? e.message : String(e);
  const lc = /line (\d+) column (\d+)/i.exec(msg);
  if (lc) return { ok: false, error: msg, line: Number(lc[1]), col: Number(lc[2]) };
  const pos = /position (\d+)/i.exec(msg);
  if (pos) return { ok: false, error: msg, ...lineColAt(text, Number(pos[1])) };
  return { ok: false, error: msg };
}

/** SVG text → a data URL for an `<img>` (images never run scripts). */
export function svgDataUrl(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

export interface DelimitedTable {
  headers: string[];
  rows: string[][];
  truncated?: boolean;
}

/** RFC-4180 CSV/TSV parser for the structured table preview. Parses quoted
 *  multiline records BEFORE applying `maxRows`, and sets `truncated: true`
 *  only when at least one non-empty data record exists past `maxRows`. */
export function parseDelimitedTable(raw: string, delimiter = ',', maxRows = 120): DelimitedTable {
  const limit = Math.max(0, maxRows);
  let headers: string[] | null = null;
  const rows: string[][] = [];
  let truncated = false;

  let row: string[] = [];
  let cell = '';
  let quoted = false;
  let cellStarted = false;
  let rowHasContent = false;

  const commitRecord = (): boolean => {
    row.push(cell);
    const nonEmpty = rowHasContent;
    const finished = row;
    row = [];
    cell = '';
    cellStarted = false;
    rowHasContent = false;
    if (!nonEmpty) return false;
    if (headers === null) {
      headers = finished;
      return false;
    }
    if (rows.length < limit) {
      rows.push(finished);
      return false;
    }
    truncated = true;
    return true;
  };

  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i];
    if (quoted) {
      if (ch === '"') {
        if (raw[i + 1] === '"') {
          cell += '"';
          i++;
        } else {
          quoted = false;
        }
      } else if (ch === '\r' && raw[i + 1] === '\n') {
        cell += '\n';
        i++;
      } else {
        cell += ch;
      }
      continue;
    }
    if (ch === '"' && !cellStarted) {
      quoted = true;
      cellStarted = true;
      rowHasContent = true;
    } else if (ch === delimiter) {
      row.push(cell);
      cell = '';
      cellStarted = false;
      rowHasContent = true;
    } else if (ch === '\r' || ch === '\n') {
      if (ch === '\r' && raw[i + 1] === '\n') i++;
      if (commitRecord()) break;
    } else {
      cell += ch;
      cellStarted = true;
      if (ch !== ' ' && ch !== '\t') rowHasContent = true;
    }
  }

  if (!truncated && (row.length > 0 || cell.length > 0 || rowHasContent)) {
    commitRecord();
  }

  if (!headers) return { headers: [], rows: [] };
  return truncated ? { headers, rows, truncated: true } : { headers, rows };
}

/** No network beyond inline/data images, https styles and fonts. With scripts
 *  on, only the page's own inline scripts run (no `src=` fetches, no XHR).
 *  `offline` (an agent's evidence snapshot): no network at all, the daemon's
 *  own evidence policy, so opening it tells no remote host anything. */
function previewCsp(scripts: boolean, offline: boolean): string {
  if (offline) return `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'">`;
  const script = scripts ? "; script-src 'unsafe-inline'" : '';
  return `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data: blob: https:; style-src 'unsafe-inline' https:; font-src data: https:${script}">`;
}

/** The ONE page backdrop every sandboxed HTML preview starts from: a light
 *  scheme with an opaque page, so an unstyled page (no `background`, no
 *  `color`) reads black-on-white in Otto's dark theme too instead of black
 *  text on the frame's dark surface. It comes BEFORE the page, so the page's
 *  own styles still win. */
export const HTML_PREVIEW_BASE =
  '<meta name="color-scheme" content="light"><style>html{color-scheme:light;background:Canvas;color:CanvasText}</style>';

/** Whether an HTML document relies on scripts to draw: a `<script>` element or
 *  an inline `on…=` handler. With scripts off such a page may look empty, so
 *  previews say why. */
export function htmlUsesScripts(content: string): boolean {
  return /<script[\s>]/i.test(content) || /<[a-z][^>]*\son[a-z]+\s*=/i.test(content);
}

/** Whether an HTML document has no visible body text or media: likely blank
 *  when its scripts don't run. Best-effort (markup stripped, not rendered). */
export function htmlLooksEmpty(content: string): boolean {
  if (/<(img|svg|canvas|video|picture|iframe|object|embed|input|button|table)[\s>/]/i.test(content.replace(/<script[\s\S]*?<\/script>/gi, ''))) return false;
  const text = content
    .replace(/<(script|style|head|template|noscript)[\s\S]*?<\/\1>/gi, '')
    .replace(/<!--[\s\S]*?-->/g, '')
    .replace(/<[^>]*>/g, '')
    .replace(/&nbsp;|\s+/g, '');
  return text.length === 0;
}

/** The `srcdoc` of a sandboxed HTML/SVG preview frame: a strict CSP meta first
 *  (a second fence behind the iframe `sandbox`), the shared light backdrop,
 *  then the page as written — or, for `svg`, the markup in a minimal centred page. */
export function buildHtmlPreviewDoc(content: string, opts: { svg?: boolean; scripts?: boolean; offline?: boolean } = {}): string {
  const csp = previewCsp(Boolean(opts.scripts), Boolean(opts.offline));
  return opts.svg
    ? `<!doctype html><html><head>${csp}${HTML_PREVIEW_BASE}<style>html,body{margin:0;height:100%;background:Canvas}body{display:flex;align-items:center;justify-content:center}svg{max-width:100%;max-height:100%}</style></head><body>${content}</body></html>`
    : `${csp}${HTML_PREVIEW_BASE}${content}`;
}
