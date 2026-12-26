// Repaint only the rows that changed (xterm's DOM renderer).
//
// xterm asks its renderer for one contiguous range, from the first dirty row
// to the last, and the DOM renderer answers by replacing every span of every
// row in it. An agent CLI redraws its status block ten times a second, and an
// agent pane also gets a full clean-up repaint each second (Terminal.svelte
// `tuiCleanup`), so one working pane rebuilt some 4,000 nodes a second to
// change a few characters: ~30 % of a core in style, layout and paint, and the
// allocation churn behind the window's memory peak. The WebGL renderer keeps a
// cell model and skips what did not change; this gives the DOM renderer the
// same rule.
//
// A row's spans are a pure function of its cells, the cursor on it, the
// selection or decorations over it, and the renderer's fonts and colours. A
// row whose inputs are those of its last paint is left alone; anything not
// covered (a selected or decorated row, joined characters, spans somebody else
// replaced) is painted as before. The parts read here are private to xterm: if
// one is missing the renderer is left as it is.
import type { Terminal } from '@xterm/xterm';

/** xterm's buffer flags (common/buffer/Constants.ts). */
const IS_COMBINED = 0x200000;
const HAS_EXTENDED = 0x10000000;

interface Line {
  _data: Uint32Array;
  _combined?: Record<number, string | undefined>;
  _extendedAttrs?: Record<number, { ext: number; urlId: number } | undefined>;
}
interface DomRenderer {
  renderRows(start: number, end: number): void;
  _rowElements?: { firstChild: unknown }[];
  _rowFactory?: { _selectionStart?: [number, number]; _selectionEnd?: [number, number] };
  dimensions?: { css: { cell: { width: number } } };
}
type Signal = (cb: () => void) => { dispose(): void };
export interface RowCacheCore {
  _bufferService?: { buffer: { ybase: number; y: number; x: number; ydisp: number; lines: { get(i: number): unknown } } };
  coreService?: { decPrivateModes: { cursorBlink?: boolean; cursorStyle?: string }; isCursorHidden: boolean; isCursorInitialized: boolean };
  _coreBrowserService?: { isFocused: boolean };
  _decorationService?: { decorations: Iterable<{ marker: { line: number } }> };
  _characterJoinerService?: { _characterJoiners?: unknown[] };
  _themeService?: { onChangeColors: Signal };
  _charSizeService?: { onCharSizeChange: Signal };
  optionsService?: { onOptionChange: Signal; rawOptions: { cursorBlink?: boolean; cursorStyle?: string; cursorInactiveStyle?: string } };
  _renderService?: { _renderer?: { value?: unknown }; setRenderer(renderer: unknown): void; _isPaused?: boolean; refreshRows?(start: number, end: number): void; _handleIntersectionChange?(entry: { isIntersecting: boolean; intersectionRatio: number }): void };
}
const coreOf = (term: Terminal): RowCacheCore | undefined => (term as unknown as { _core?: RowCacheCore })._core;

interface Painted {
  element: unknown;
  /** The row's first span: xterm replaces them all whenever it paints a row,
   *  so another one means somebody painted it since (a link's underline). */
  first: unknown;
  cells: Uint32Array;
  /** Text and attributes xterm keeps outside the cell array. */
  extra: string;
  cursor: string;
  epoch: number;
}

/** The combined characters and extended attributes of a line, '' for none. */
function extraOf(line: Line): string {
  const d = line._data;
  let out = '';
  for (let i = 0, x = 0; i < d.length; i += 3, x++) {
    if (d[i] & IS_COMBINED) out += `${x}=${line._combined?.[x]};`;
    if (d[i + 2] & HAS_EXTENDED) out += `${x}:${line._extendedAttrs?.[x]?.ext}:${line._extendedAttrs?.[x]?.urlId};`;
  }
  return out;
}

function sameCells(a: Uint32Array, b: Uint32Array): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

/** Wrap one DOM renderer's `renderRows`. `epoch` changes whenever fonts,
 *  colours or options do. False when the renderer is not one we know. */
export function cacheRows(core: RowCacheCore, value: unknown, epoch: () => number): boolean {
  const renderer = value as DomRenderer | undefined;
  const { _bufferService: buffers, coreService: state, _coreBrowserService: browser, _decorationService: decorations,
    _characterJoinerService: joiners, optionsService: options } = core;
  if (!renderer?._rowElements || !renderer._rowFactory || !renderer.dimensions || !buffers || !state || !browser
    || !decorations || !Array.isArray(joiners?._characterJoiners) || !options) return false;
  const factory = renderer._rowFactory;
  const rows: (Painted | undefined)[] = [];
  const paint = renderer.renderRows.bind(renderer);
  let cellWidth = -1;

  renderer.renderRows = (start, end) => {
    // A resize swaps the array and its elements: always read the live one.
    const elements = renderer._rowElements!;
    const width = renderer.dimensions!.css.cell.width;
    if (width !== cellWidth) { rows.length = 0; cellWidth = width; }
    const buffer = buffers.buffer;
    const now = epoch();
    const joined = joiners!._characterJoiners!.length > 0;
    const marked = new Set<number>();
    for (const d of decorations.decorations) marked.add(d.marker.line);
    const from = factory._selectionStart?.[1], to = factory._selectionEnd?.[1];
    const top = from === undefined || to === undefined ? Infinity : Math.min(from, to);
    const bottom = from === undefined || to === undefined ? -Infinity : Math.max(from, to);
    const cursorRow = buffer.ybase + buffer.y;
    const cursor = [buffer.x, state.decPrivateModes.cursorStyle ?? options.rawOptions.cursorStyle, options.rawOptions.cursorInactiveStyle,
      state.decPrivateModes.cursorBlink ?? options.rawOptions.cursorBlink, state.isCursorHidden, state.isCursorInitialized, browser.isFocused].join();

    let run = -1;
    const flush = (until: number): void => {
      if (run >= 0) paint(run, until);
      run = -1;
    };
    const todo: { y: number; line: Line; cursor: string }[] = [];
    for (let y = start; y <= end; y++) {
      const row = y + buffer.ydisp;
      const line = buffer.lines.get(row) as Line | undefined;
      const element = elements[y];
      const plain = !joined && !!element && line?._data instanceof Uint32Array && !marked.has(row) && (row < top || row > bottom);
      const at = row === cursorRow ? cursor : '';
      const last = rows[y];
      if (plain && last && last.epoch === now && last.element === element && last.first === element.firstChild
        && last.cursor === at && sameCells(last.cells, line._data) && last.extra === extraOf(line)) {
        flush(y - 1);
        continue;
      }
      if (run < 0) run = y;
      if (plain) todo.push({ y, line, cursor: at });
      else rows[y] = undefined;
    }
    flush(end);
    for (const { y, line, cursor: at } of todo) {
      const element = elements[y];
      const old = rows[y]?.cells;
      const cells = old?.length === line._data.length ? old : new Uint32Array(line._data.length);
      cells.set(line._data);
      rows[y] = { element, first: element.firstChild, cells, extra: extraOf(line), cursor: at, epoch: now };
    }
    rows.length = Math.min(rows.length, elements.length);
  };
  return true;
}

/** Keep every DOM renderer this terminal gets on the row cache: the first one,
 *  and each one xterm falls back to when the WebGL addon goes away. */
export function installRowCache(term: Terminal): void {
  const core = coreOf(term), service = core?._renderService;
  if (!core || !service?.setRenderer || !core._themeService || !core._charSizeService || !core.optionsService) return;
  let epoch = 0;
  const bump = (): void => { epoch++; };
  // These live and die with the terminal, like xterm's own listeners.
  core._themeService.onChangeColors(bump);
  core._charSizeService.onCharSizeChange(bump);
  core.optionsService.onOptionChange(bump);
  const watch = (value: unknown): void => {
    if (!cacheRows(core, value, () => epoch)) return;
    // A selection refresh, which xterm sends on every scrolled line, paints
    // directly and so ignores the pause. While paused, ask for the full paint
    // on return instead.
    const dom = value as DomRenderer;
    const paint = dom.renderRows.bind(dom);
    dom.renderRows = (start, end) => {
      if (service._isPaused && service.refreshRows) service.refreshRows(start, end);
      else paint(start, end);
    };
    // These clear xterm's glyph widths or rows without another signal.
    const renderer = value as Record<string, ((...args: unknown[]) => void) | undefined>;
    for (const name of ['clear', 'handleResize', 'handleCharSizeChanged', 'handleDevicePixelRatioChange']) {
      const original = renderer[name]?.bind(value);
      if (original) renderer[name] = (...args) => { bump(); original(...args); };
    }
  };
  watch(service._renderer?.value);
  const setRenderer = service.setRenderer.bind(service);
  service.setRenderer = (value) => {
    if (value) watch(value);
    setRenderer(value);
  };
}

/** Stop or resume painting. xterm pauses itself when its element leaves the
 *  viewport, but a kept page under another one is still "in" it, and a hidden
 *  page kept painting. Uses xterm's own pause: output still parses, and
 *  resuming paints once if anything changed. */
export function setRenderPaused(term: Terminal | null, paused: boolean): void {
  if (!term) return;
  try {
    coreOf(term)?._renderService?._handleIntersectionChange?.({ isIntersecting: !paused, intersectionRatio: paused ? 0 : 1 });
  } catch {
    /* private API moved, or the terminal is going away: it just keeps painting */
  }
}
