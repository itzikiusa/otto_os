/** Terminal text recognition is independent of session state and side effects.
 * Which file a printed relative path names is verified against the daemon
 * (`POST /api/v1/fs/resolve`, lib/pathLinks): nothing here guesses a cwd. */
import {
  KNOWN_EXTENSIONLESS_NAMES,
  KNOWN_FILE_EXTS,
  hasFileExtParentSegment,
  looksLikeNonPath,
  splitLocation,
} from '../pathLinks/resolve.ts';

export interface TerminalLink {
  start: number;
  end: number;
  kind: 'url' | 'file';
  text: string;
  path?: string;
  line?: number;
  endLine?: number;
  col?: number;
  endCol?: number;
}

const LOC_SUFFIX_SRC =
  '(?::[1-9]\\d*(?::[1-9]\\d*)?(?:-[1-9]\\d*(?::[1-9]\\d*)?)?|#L[1-9]\\d*(?:-L[1-9]\\d*|[C:][1-9]\\d*)?|\\([1-9]\\d*(?:,\\s*[1-9]\\d*)?\\))';

// `file`: needs a known extension or known name (prose is full of `a/b`).
// `dir`: also a folder printed with its trailing slash (`marketing/tour/`).
// `any`: an explicit OSC8 target — the program said it is a link.
function fileTarget(
  raw: string,
  mode: 'file' | 'dir' | 'any' = 'file',
): Pick<TerminalLink, 'path' | 'line' | 'endLine' | 'col' | 'endCol'> | null {
  if (!raw || /[\n\r\x00]/.test(raw) || /^[a-z][a-z\d+.-]*:\/\//i.test(raw)) return null;
  const loc = splitLocation(raw);
  const path = loc.path;
  if (!path || /[<>|*?:│]/.test(path) || path === '/' || looksLikeNonPath(path)) return null;
  if (hasFileExtParentSegment(path)) return null;
  const folder = path.endsWith('/');
  if (
    folder &&
    (mode === 'file' ||
      loc.line !== undefined ||
      (mode === 'dir' &&
        !/^(?:~\/|\.{1,2}\/|\/)?[\p{L}\p{N}_@.+-]+(?:\/[\p{L}\p{N}_@.+-]+)*\/$/u.test(path)))
  ) {
    return null;
  }
  const name = path.split('/').at(-1) ?? '';
  const ext = /\.([a-z\d]{1,12})$/i.exec(name)?.[1].toLowerCase();
  if (
    !folder &&
    mode !== 'any' &&
    !KNOWN_EXTENSIONLESS_NAMES.has(name) &&
    !(ext && (path.includes('/') ? /^[a-z]/i.test(ext) : KNOWN_FILE_EXTS.has(ext)))
  ) {
    return null;
  }
  return { path, line: loc.line, endLine: loc.endLine, col: loc.col, endCol: loc.endCol };
}

const FIRST_ROOTED_BOUNDARY_RE = /[\n\r\t<>"'`(){}\[\]|│;]|&&|\|\||->|=>|\b\w+'[a-z]+/i;
const FIRST_ROOTED_CONJ_RE = /\s+(?:(?:and|or|then|but)\s+|(?=~?\/|\.{1,2}\/))/;
const FIRST_ROOTED_END_RE = new RegExp(
  `\\.[a-z][a-z\\d]{0,11}${LOC_SUFFIX_SRC}?(?=$|[\\s,;!?):]|\\.(?=\\s|$))`,
  'i',
);
const HOST_PORT_PROSE_RE = /\.(?:com|org|net|io)(?::|$)/i;
const DELIM_RE = /\]\(([^)\n]+)\)|(["'`])([^\n]*?)\2/g;
const URL_RE = /\bhttps?:\/\/[^\s<>"'`()\[\]\x00]+/gi;
const ROOTED_START_RE = /(?<![\p{L}\p{N}_@.+/:~-])(?:~\/|\.{1,2}\/|\/)/gu;
const HARD_WRAP_START_RE = /(?<![\p{L}\p{N}_@.+/:~-])(?:~\/|\.{1,2}\/|\/|[\p{L}\p{N}_@.+-]+\/)/gu;

// Printed rooted paths can contain directory spaces. Stop at the first file
// boundary, shell operators, apostrophes, or closing brackets rather than
// greedily consuming following prose or another reference.
function firstRootedFile(raw: string): string | null {
  const bounded = raw
    .slice(0, 2048)
    .split(FIRST_ROOTED_BOUNDARY_RE, 1)[0]
    .split(FIRST_ROOTED_CONJ_RE, 1)[0];
  const end = FIRST_ROOTED_END_RE.exec(bounded);
  if (!end) return null;
  const candidate = bounded.slice(0, end.index + end[0].length);
  const target = fileTarget(candidate);
  if (!target?.path) return null;
  // A host:port after an incomplete path is prose, not a spaced filename.
  const name = target.path.split('/').at(-1) ?? '';
  if (/\s/.test(name) && HOST_PORT_PROSE_RE.test(candidate)) return null;
  return candidate;
}

const TOKEN_RE = new RegExp(
  `(?<![\\p{L}\\p{N}_@.+/:~-])(?:~\\/|\\.{1,2}\\/|\\/)?[\\p{L}\\p{N}_@.+-]+(?:\\/[\\p{L}\\p{N}_@.+-]+)*(?:\\/(?![\\p{L}\\p{N}_@+-])|${LOC_SUFFIX_SRC})?`,
  'gu',
);

export function scanTerminalLinks(text: string, allowFiles = true): TerminalLink[] {
  const hits: TerminalLink[] = [];
  const occupied: { start: number; end: number }[] = [];
  const overlap = (start: number, end: number) => occupied.some((h) => start < h.end && end > h.start);
  const add = (raw: string, start: number) => {
    if (!raw || overlap(start, start + raw.length)) return;
    if (/^https?:\/\//i.test(raw)) {
      hits.push({ start, end: start + raw.length, text: raw, kind: 'url' });
      occupied.push({ start, end: start + raw.length });
      return;
    }
    if (!allowFiles) return;
    // Slash-separated prose list containing an intermediate file extension
    // (e.g. `Icon.svelte/VirtualList/.../keys.ts` or `foo.ts/bar.ts`): NEVER
    // emit the combined string as one path — test each segment individually.
    if (raw.includes('/') && hasFileExtParentSegment(splitLocation(raw).path)) {
      let offset = 0;
      for (const part of raw.split('/')) {
        if (part) {
          const target = fileTarget(part, 'file');
          if (target && !overlap(start + offset, start + offset + part.length)) {
            hits.push({
              start: start + offset,
              end: start + offset + part.length,
              text: part,
              kind: 'file',
              ...target,
            });
            occupied.push({ start: start + offset, end: start + offset + part.length });
          }
        }
        offset += part.length + 1;
      }
      return;
    }
    const target = fileTarget(raw, 'dir');
    if (!target) return;
    hits.push({ start, end: start + raw.length, text: raw, kind: 'file', ...target });
    occupied.push({ start, end: start + raw.length });
  };

  // Delimited destinations are parsed first, retaining spaces rather than
  // trying to guess where a path ends in ordinary prose.
  for (const match of text.matchAll(DELIM_RE)) {
    const raw = match[1] ?? match[3];
    const start = match.index + (match[1] !== undefined ? 2 : 1);
    add(raw, start);
  }
  for (const match of text.matchAll(URL_RE)) {
    add(match[0].replace(/[.,;:!?]+$/, ''), match.index);
  }
  if (allowFiles) {
    for (const match of text.matchAll(ROOTED_START_RE)) {
      const raw = firstRootedFile(text.slice(match.index));
      if (raw) add(raw, match.index);
    }
    for (const match of text.matchAll(TOKEN_RE)) {
      const cleaned = match[0].replace(/[.,;:]+$/, '');
      add(cleaned, match.index);
    }
  }
  return hits.sort((a, b) => a.start - b.start);
}

/** An OSC8 target as a link: http(s), or a local file / folder exactly as the
 * program wrote it (a relative one is resolved on click, like printed text). */
export function oscTerminalLink(target: string, allowFiles: boolean): TerminalLink | null {
  if (/^https?:\/\//i.test(target)) return { start: 0, end: target.length, text: target, kind: 'url' };
  if (!allowFiles) return null;
  let raw = target;
  if (/^file:\/\//i.test(raw)) {
    try {
      const url = new URL(raw);
      if (url.hostname && url.hostname !== 'localhost') return null;
      // URL.pathname normalizes dot segments, which is wrong for filesystem
      // symlinks. Validate authority with URL, decode the original path only.
      const original = /^file:\/\/[^/?#]*(\/[^?#]*)(#[^\s]*)?$/i.exec(raw);
      if (!original) return null;
      raw = decodeURIComponent(original[1]) + (original[2] ?? '');
    } catch {
      return null;
    }
  } else if (/^[a-z][a-z\d+.-]*:/i.test(raw)) return null;
  const parsed = fileTarget(raw, 'any');
  return parsed?.path ? { start: 0, end: target.length, text: target, kind: 'file', ...parsed, path: parsed.path } : null;
}

interface Cell {
  getChars(): string;
  getWidth(): number;
  getFgColorMode?(): number;
  getFgColor?(): number;
  getBgColorMode?(): number;
  getBgColor?(): number;
  isBold?(): number;
  isItalic?(): number;
  isUnderline?(): number;
}
interface BufferLine {
  isWrapped: boolean;
  length: number;
  getCell(x: number): Cell | undefined;
}
interface Buffer {
  length: number;
  getLine(y: number): BufferLine | undefined;
}
interface Point {
  x: number;
  y: number;
}
export interface TerminalBufferLink extends TerminalLink {
  range: { start: Point; end: Point };
}

interface MappedRow {
  text: string;
  starts: Point[];
  ends: Point[];
  /** Packed numeric style tag: `0` = default unstyled, >0 = 23-bit SMI bitmask for
   *  palette/attr cells, <0 = interned ID for 24-bit truecolor RGB combinations. */
  styles: number[];
}

const RGB_STYLE_LIMIT = 4096;
const rgbStyleIds = new Map<string, number>();
let nextRgbStyleId = -1;

function cellStyle(cell: Cell | undefined): number {
  if (!cell) return 0;
  const fgMode = cell.getFgColorMode?.() ?? 0;
  const bgMode = cell.getBgColorMode?.() ?? 0;
  const bold = cell.isBold?.() ? 1 : 0;
  const italic = cell.isItalic?.() ? 1 : 0;
  const underline = cell.isUnderline?.() ? 1 : 0;
  if (!fgMode && !bgMode && !bold && !italic && !underline) return 0;
  const fgColor = cell.getFgColor?.() ?? 0;
  const bgColor = cell.getBgColor?.() ?? 0;
  // Normalize xterm color-mode flags (0x01000000..0x03000000) or small mock values (1..3).
  const fgM = fgMode === 0 ? 0 : fgMode >= 0x1000000 ? (fgMode >>> 24) & 3 : fgMode;
  const bgM = bgMode === 0 ? 0 : bgMode >= 0x1000000 ? (bgMode >>> 24) & 3 : bgMode;
  const fgSmall = fgM >= 0 && fgM <= 3 && fgColor >= 0 && fgColor <= 0xff;
  const bgSmall = bgM >= 0 && bgM <= 3 && bgColor >= 0 && bgColor <= 0xff;
  if (fgSmall && bgSmall) {
    return (
      fgM |
      (fgColor << 2) |
      (bgM << 10) |
      (bgColor << 12) |
      (bold << 20) |
      (italic << 21) |
      (underline << 22)
    );
  }
  const key = `${fgMode}:${fgColor}:${bgMode}:${bgColor}:${bold}:${italic}:${underline}`;
  let id = rgbStyleIds.get(key);
  if (id === undefined) {
    if (rgbStyleIds.size >= RGB_STYLE_LIMIT) {
      rgbStyleIds.clear();
      nextRgbStyleId = -1;
    }
    id = nextRgbStyleId--;
    rgbStyleIds.set(key, id);
  }
  return id;
}

function mappedRow(buffer: Buffer, y: number, keepPadding = false): MappedRow {
  const result: MappedRow = { text: '', starts: [], ends: [], styles: [] };
  const line = buffer.getLine(y);
  if (!line) return result;
  let last = line.length;
  if (!keepPadding) while (last > 0 && !line.getCell(last - 1)?.getChars()) last--;
  for (let x = 0; x < last; x++) {
    const cell = line.getCell(x),
      width = cell?.getWidth() ?? 1;
    if (!width) continue;
    const chars = cell?.getChars() || ' ';
    const style = cellStyle(cell);
    result.text += chars;
    for (let i = 0; i < chars.length; i++) {
      result.starts.push({ x: x + 1, y: y + 1 });
      result.ends.push({ x: x + width, y: y + 1 });
      result.styles.push(style);
    }
  }
  return result;
}

/** Replace any `/` that sits on a cell-style boundary (e.g. styled inline code
 *  `Icon.svelte` + unstyled `/` + styled `VirtualList`) with `\x00` so the
 *  scanner splits tokens cleanly while preserving 1:1 character offsets. */
function applyStyleBoundaries(text: string, styles: number[]): string {
  let out = '';
  let changed = false;
  for (let i = 0; i < text.length; i++) {
    if (text[i] === '/' && i > 0 && i + 1 < text.length) {
      // Never split URL scheme slashes (`://`).
      const isUrlSlash =
        (text[i - 1] === ':' && text[i + 1] === '/') ||
        (i >= 2 && text[i - 2] === ':' && text[i - 1] === '/');
      if (!isUrlSlash && (styles[i - 1] !== styles[i] || styles[i] !== styles[i + 1])) {
        if (!changed) {
          out = text.slice(0, i);
          changed = true;
        }
        out += '\x00';
        continue;
      }
    }
    if (changed) out += text[i];
  }
  return changed ? out : text;
}

interface LogicalRow extends MappedRow {
  endY: number;
}

function logicalStart(buffer: Buffer, y: number): number | null {
  let count = 0;
  while (y > 0 && buffer.getLine(y)?.isWrapped) {
    if (++count > 128) return null;
    y--;
  }
  return y;
}

function mappedLogicalRow(buffer: Buffer, y: number): LogicalRow | null {
  const result: LogicalRow = { text: '', starts: [], ends: [], styles: [], endY: y };
  for (let count = 0; count < 128; count++, y++) {
    const continues = buffer.getLine(y + 1)?.isWrapped ?? false;
    const part = mappedRow(buffer, y, continues);
    result.text += part.text;
    result.starts.push(...part.starts);
    result.ends.push(...part.ends);
    result.styles.push(...part.styles);
    result.endY = y;
    if (result.text.length > 16384) return null;
    if (!continues) return result;
  }
  return null;
}

/** TUIs can write physical CRLF/cursor-addressed rows instead of soft wraps.
 * Only pair an explicitly delimited path, or an incomplete styled path at the
 * right margin with a matching styled continuation. Never join ordinary prose. */
function hardWrappedLinks(buffer: Buffer, row: number): TerminalBufferLink[] {
  const links: TerminalBufferLink[] = [];
  const start = logicalStart(buffer, row - 1);
  if (start === null) return [];
  const candidates = [start];
  for (let count = 0; count < 3 && candidates[0] > 0; count++) {
    const previous = logicalStart(buffer, candidates[0] - 1);
    if (previous === null) break;
    candidates.unshift(previous);
  }
  for (const y of candidates) {
    const first = mappedLogicalRow(buffer, y);
    if (!first) continue;
    for (const match of first.text.matchAll(HARD_WRAP_START_RE)) {
      const prefix = first.text.slice(match.index).trimEnd();
      if (!prefix || prefix.length > 2048 || fileTarget(prefix) || /[<>|?*:"'`(){}\[\]]/.test(prefix)) continue;
      const before = first.text.slice(0, match.index).trimEnd().at(-1);
      const closing = before === '(' ? ')' : before === '"' || before === "'" || before === '`' ? before : null;
      const style = first.styles[match.index];
      const uniform = (part: MappedRow, s: number, e: number) => {
        if (!style) return false;
        for (let k = s; k < e; k++) if (part.styles[k] !== style) return false;
        return true;
      };
      const atEdge = (part: MappedRow, end: number) => {
        const point = part.ends[end - 1];
        return !!point && point.x >= (buffer.getLine(point.y - 1)?.length ?? 0) - 8;
      };
      const prefixEnd = match.index + prefix.length;
      const relativeBold =
        /^\.{1,2}\//.test(prefix) &&
        !!buffer.getLine(first.starts[match.index].y - 1)?.getCell(first.starts[match.index].x - 1)?.isBold?.() &&
        prefixEnd === first.text.length;
      if (!closing && !uniform(first, match.index, prefixEnd)) continue;
      const edge = atEdge(first, prefixEnd);
      if (!closing && !edge && !relativeBold) continue;
      let text = prefix;
      const segments = [{ part: first, start: match.index, end: match.index + prefix.length }];
      let nextY = first.endY + 1;
      for (let count = 0; count < 3 && nextY < buffer.length; count++) {
        const next = mappedLogicalRow(buffer, nextY);
        if (!next) break;
        nextY = next.endY + 1;
        const indent = /^[ \t]{1,8}(?=\S)/.exec(next.text)?.[0].length;
        if (!indent) break;
        let fragment = next.text.slice(indent),
          complete = false;
        if (closing) {
          const end = fragment.indexOf(closing);
          if (end >= 0) {
            fragment = fragment.slice(0, end);
            complete = true;
          } else fragment = fragment.trimEnd();
          if (/[<>|?*:"'`(){}\[\]]/.test(fragment)) break;
        } else {
          fragment = /^[\p{L}\p{N}_@.+~/#:-]+/u.exec(fragment)?.[0] ?? '';
          fragment = fragment.replace(/[.,;]+$/, '');
          if (!fragment || !uniform(next, indent, indent + fragment.length)) break;
          if (count === 0 && !edge && !(relativeBold && fragment.startsWith('/'))) break;
          complete = !!fileTarget(text + fragment);
          if (!complete && (!atEdge(next, indent + fragment.length) || indent + fragment.length !== next.text.length)) break;
        }
        if (!fragment || text.length + fragment.length > 2048) break;
        text += fragment;
        segments.push({ part: next, start: indent, end: indent + fragment.length });
        if (!complete) continue;
        const target = fileTarget(text);
        if (target) {
          for (const segment of segments) {
            const positions = segment.part.starts.slice(segment.start, segment.end);
            const firstIndex = positions.findIndex((point) => point.y === row);
            const lastIndex = positions.findLastIndex((point) => point.y === row);
            const sPt = segment.part.starts[segment.start + firstIndex],
              ePt = segment.part.ends[segment.start + lastIndex];
            if (firstIndex >= 0 && sPt && ePt) {
              links.push({
                start: segment.start,
                end: segment.end,
                kind: 'file',
                text,
                ...target,
                range: { start: sPt, end: ePt },
              });
            }
          }
        }
        break;
      }
    }
  }
  return links.filter(
    (link, index) =>
      !links.slice(0, index).some((previous) => previous.range.start.x <= link.range.end.x && previous.range.end.x >= link.range.start.x),
  );
}

// Per-buffer row parse cache keyed by logical text + style signature so mouse
// hovers over the same terminal row avoid re-running all link regexes AND hard-wrap scans.
const ROW_CACHE_MAX = 128;
const rowParseCache = new WeakMap<Buffer, Map<string, { sig: string; links: TerminalBufferLink[] }>>();
const hardWrapCache = new WeakMap<Buffer, Map<number, { sig: string; links: TerminalBufferLink[] }>>();

function styleSignature(styles: number[]): string {
  let sig = '';
  let prev = -999999999;
  for (let i = 0; i < styles.length; i++) {
    const s = styles[i];
    if (s !== prev) {
      sig += `${i}:${s};`;
      prev = s;
    }
  }
  return sig;
}

/** Build a fast raw-text signature of the surrounding physical lines [row-4..row+3]
 *  that `hardWrappedLinks` can inspect, so repeated hovers hit cache cleanly. */
function hardWrapWindowSig(buffer: Buffer, row: number): string {
  const lo = Math.max(0, row - 5);
  const hi = Math.min(buffer.length - 1, row + 3);
  let sig = '';
  for (let y = lo; y <= hi; y++) {
    const line = buffer.getLine(y);
    if (!line) {
      sig += '\x1e';
      continue;
    }
    sig += line.isWrapped ? 'W:' : 'N:';
    let last = line.length;
    while (last > 0 && !line.getCell(last - 1)?.getChars()) last--;
    for (let x = 0; x < last; x++) {
      const c = line.getCell(x);
      if (c && c.getWidth() !== 0) sig += c.getChars() || ' ';
    }
    // Include boundary style of first/last non-empty cells to detect style edits.
    if (last > 0) sig += `\x1f${cellStyle(line.getCell(0))},${cellStyle(line.getCell(last - 1))}`;
    sig += '\x1e';
  }
  return sig;
}

function cachedHardWrappedLinks(buffer: Buffer, row: number): TerminalBufferLink[] {
  let cache = hardWrapCache.get(buffer);
  const sig = hardWrapWindowSig(buffer, row);
  const hit = cache?.get(row);
  if (hit && hit.sig === sig) return hit.links;
  const links = hardWrappedLinks(buffer, row);
  if (!cache) {
    cache = new Map();
    hardWrapCache.set(buffer, cache);
  }
  cache.set(row, { sig, links });
  if (cache.size > ROW_CACHE_MAX) {
    const oldest = cache.keys().next().value;
    if (oldest !== undefined) cache.delete(oldest);
  }
  return links;
}

/** xterm rows are 1-based; link end cells are inclusive. Match a logical line
 * across soft wraps, preserving the position of wide and combining characters.
 * A pathological uninterrupted stream is bounded to 128 rows per hover. */
export function terminalLinksForRow(buffer: Buffer, row: number, allowFiles: boolean): TerminalBufferLink[] {
  const first = logicalStart(buffer, row - 1);
  if (first === null) return [];
  const mapped = mappedLogicalRow(buffer, first);
  if (!mapped) return [];
  const { text, starts, ends, styles } = mapped;
  const hard = allowFiles ? cachedHardWrappedLinks(buffer, row) : [];

  let bufCache = rowParseCache.get(buffer);
  const cacheKey = `${row}:${allowFiles ? 1 : 0}`;
  const sig = `${text}\0${styleSignature(styles)}`;
  let ordinary: TerminalBufferLink[];
  const cached = bufCache?.get(cacheKey);
  if (cached && cached.sig === sig) {
    ordinary = cached.links;
  } else {
    const scanText = applyStyleBoundaries(text, styles);
    ordinary = scanTerminalLinks(scanText, allowFiles).flatMap((hit) => {
      const start = starts[hit.start],
        end = ends[hit.end - 1];
      return start && end && start.y <= row && end.y >= row ? [{ ...hit, range: { start, end } }] : [];
    });
    if (!bufCache) {
      bufCache = new Map();
      rowParseCache.set(buffer, bufCache);
    }
    bufCache.set(cacheKey, { sig, links: ordinary });
    if (bufCache.size > ROW_CACHE_MAX) {
      const oldest = bufCache.keys().next().value;
      if (oldest !== undefined) bufCache.delete(oldest);
    }
  }

  return [
    ...hard,
    ...ordinary.filter(
      (link) =>
        !hard.some(
          (h) =>
            (link.range.start.y < row || link.range.start.x <= h.range.end.x) &&
            (link.range.end.y > row || link.range.end.x >= h.range.start.x),
        ),
    ),
  ];
}

/** The link under a cell (1-based column and row, as the ranges): a touch tap's target. */
export function terminalLinkAt(buffer: Buffer, col: number, row: number, allowFiles: boolean): TerminalBufferLink | undefined {
  return terminalLinksForRow(buffer, row, allowFiles).find(
    ({ range: r }) => (row > r.start.y || col >= r.start.x) && (row < r.end.y || col <= r.end.x),
  );
}
