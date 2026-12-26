// Right-to-left rows in the terminal (ui.rtlBidi, DOM renderer only).
//
// Terminal.svelte lets the browser lay a Hebrew or Arabic row out right to
// left. xterm knows nothing about that: it turns a pointer into a column by
// dividing by the cell width, and paints the selection at "column x width".
// On such a row both are wrong, so a drag selected other words than the ones
// under the pointer, painted a block over the text and hid it, and links were
// only clickable where nothing was drawn.
//
// The rows are real DOM text, so the browser can say where each cell is. This
// module reads that map and answers with it wherever xterm asks for a column
// or paints a selection. Rows without right-to-left text are left to xterm and
// keep its exact column grid.
import type { Terminal } from '@xterm/xterm';

/** Hebrew, Arabic, Syriac, Thaana, NKo and their presentation forms. */
const RTL_CHAR = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff]/;
/** The class Terminal.svelte's stylesheet reflows. */
export const BIDI_ROW = 'bidi';

export interface CellBox {
  /** 0-based column. */
  col: number;
  /** Columns the character takes (2 for a wide one). */
  width: number;
  left: number;
  right: number;
}

/** True when the first letter of the text is right-to-left. The row's
 *  direction is set from this; `unicode-bidi: plaintext` would pick the same
 *  one, but WebKit then puts blanks at the end of the row before the text. */
export function rtlBase(text: string): boolean {
  const first = /\p{L}/u.exec(text)?.[0];
  return !!first && RTL_CHAR.test(first);
}

/** Whether cell `i` is drawn right to left: the next one sits on its left. */
function drawnRtl(cells: readonly CellBox[], i: number, base: boolean): boolean {
  const c = cells[i], next = cells[i + 1], prev = cells[i - 1];
  const near = (a: number, b: number) => Math.abs(a - b) < 1;
  if (next && near(next.right, c.left)) return true;
  if (next && near(next.left, c.right)) return false;
  if (prev && near(prev.left, c.right)) return true;
  if (prev && near(prev.right, c.left)) return false;
  return base;
}

/** The 1-based column under `x`. With `edge` it is the nearest boundary
 *  between two cells instead, as xterm wants for a selection. Beside the text
 *  it is the first column on the side the row starts at, and the one after the
 *  last character on the other. */
export function columnAt(cells: readonly CellBox[], x: number, base: boolean, edge: boolean): number {
  if (cells.length === 0) return 1;
  let left = Infinity, right = -Infinity, best = 0, distance = Infinity;
  for (let i = 0; i < cells.length; i++) {
    const c = cells[i];
    left = Math.min(left, c.left);
    right = Math.max(right, c.right);
    const d = x < c.left ? c.left - x : x > c.right ? x - c.right : 0;
    if (d < distance) { distance = d; best = i; }
  }
  const last = cells[cells.length - 1], after = last.col + last.width + 1;
  if (x > right) return base ? 1 : after;
  if (x < left) return base ? after : 1;
  const c = cells[best];
  if (!edge) return c.col + 1;
  const firstHalf = x < (c.left + c.right) / 2 !== drawnRtl(cells, best, base);
  return c.col + 1 + (firstHalf ? 0 : c.width);
}

/** The boxes that cover the cells from column `from` up to `to` (0-based,
 *  `to` excluded), with the ones that touch joined. */
export function selectionBoxes(cells: readonly CellBox[], from: number, to: number): { left: number; right: number }[] {
  const picked = cells.filter((c) => c.col + c.width > from && c.col < to && c.right > c.left)
    .map((c) => ({ left: c.left, right: c.right }))
    .sort((a, b) => a.left - b.left);
  const out: { left: number; right: number }[] = [];
  for (const box of picked) {
    const prev = out[out.length - 1];
    if (prev && box.left - prev.right < 1) prev.right = Math.max(prev.right, box.right);
    else out.push(box);
  }
  return out;
}

type Pos = [number, number];
interface Core {
  _mouseService?: {
    getCoords(event: { clientX: number; clientY: number }, element: HTMLElement, cols: number, rows: number, isSelection?: boolean): Pos | undefined;
    getMouseReportCoords(event: MouseEvent, element: HTMLElement): { col: number; row: number; x: number; y: number } | undefined;
  };
  _renderService?: {
    dimensions: { css: { cell: { width: number; height: number } } };
    _renderer?: { value?: {
      renderRows(start: number, end: number): void;
      handleSelectionChanged(start: Pos | undefined, end: Pos | undefined, columnSelectMode: boolean): void;
    } };
  };
}

interface RowMap { cells: CellBox[]; base: boolean }
const lookups = new WeakMap<Terminal, (y: number, clientX: number, edge: boolean) => number | null>();

/** The 1-based column drawn under `clientX` in viewport row `y` (0-based), or
 *  null when the row is on xterm's own grid. */
export function bidiColumnAt(term: Terminal, y: number, clientX: number, edge = false): number | null {
  return lookups.get(term)?.(y, clientX, edge) ?? null;
}

/** Teach an opened, DOM-rendered terminal where its right-to-left rows are
 *  drawn. It only acts while the host element reflows them. */
export function installBidi(term: Terminal): void {
  const core = (term as unknown as { _core?: Core })._core;
  const mouse = core?._mouseService, render = core?._renderService, renderer = render?._renderer?.value;
  const rows = term.element?.querySelector<HTMLElement>('.xterm-rows');
  const layer = term.element?.querySelector<HTMLElement>('.xterm-selection');
  if (!mouse || !render || !renderer || !rows || !layer || lookups.has(term)) return;

  const active = () => !!term.element?.closest('.rtl-bidi');
  // xterm replaces a row's spans whenever it repaints it, so its first span
  // identifies one painting of the row.
  const maps = new WeakMap<ChildNode, RowMap & { rowWidth: number }>();

  function mapRow(y: number): RowMap | null {
    const row = rows!.children[y] as HTMLElement | undefined;
    const key = row?.firstChild;
    if (!row || !key || !row.classList.contains(BIDI_ROW)) return null;
    const box = row.getBoundingClientRect();
    const known = maps.get(key);
    if (known && known.rowWidth === box.width) return known;
    const line = term.buffer.active.getLine(term.buffer.active.viewportY + y);
    if (!line) return null;
    const cells: CellBox[] = [];
    const range = document.createRange();
    const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
    let node = walker.nextNode(), at = 0;
    for (let col = 0; col < line.length && node; col++) {
      const cell = line.getCell(col);
      const width = cell?.getWidth() ?? 1;
      if (!width) continue;
      const length = cell?.isInvisible() ? 1 : cell?.getChars().length || 1;
      while (node && at >= (node.textContent?.length ?? 0)) { node = walker.nextNode(); at = 0; }
      if (!node) break;
      range.setStart(node, at);
      range.setEnd(node, Math.min(at + length, node.textContent?.length ?? 0));
      at += length;
      const r = range.getBoundingClientRect();
      cells.push({ col, width, left: r.left - box.left, right: r.right - box.left });
    }
    const map = { cells, base: rtlBase(row.textContent ?? ''), rowWidth: box.width };
    maps.set(key, map);
    return map;
  }

  const lookup = (y: number, clientX: number, edge: boolean): number | null => {
    if (!active()) return null;
    const map = mapRow(y);
    if (!map) return null;
    return columnAt(map.cells, clientX - rows.children[y].getBoundingClientRect().left, map.base, edge);
  };
  lookups.set(term, lookup);

  // Every pointer question goes through these two: selection, double-click,
  // links, and the clicks a mouse-aware CLI receives.
  const getCoords = mouse.getCoords.bind(mouse);
  mouse.getCoords = (event, element, cols, rowCount, isSelection) => {
    const at = getCoords(event, element, cols, rowCount, isSelection);
    const col = at ? lookup(at[1] - 1, event.clientX, !!isSelection) : null;
    if (at && col !== null) at[0] = Math.min(Math.max(col, 1), cols + (isSelection ? 1 : 0));
    return at;
  };
  const getReport = mouse.getMouseReportCoords.bind(mouse);
  mouse.getMouseReportCoords = (event, element) => {
    const at = getReport(event, element);
    const col = at ? lookup(at.row, event.clientX, false) : null;
    if (!at || col === null) return at;
    const c = Math.min(col, term.cols) - 1;
    return { ...at, col: c, x: Math.floor((c + 0.5) * render.dimensions.css.cell.width) };
  };

  let selection: { start: Pos; end: Pos; block: boolean } | null = null;
  let painting = false;

  function paintSelection(): void {
    if (!selection || !active()) return;
    const top = term.buffer.active.viewportY, { block } = selection;
    let { start, end } = selection;
    if (block && start[0] > end[0]) [start, end] = [[end[0], start[1]], [start[0], end[1]]];
    const first = Math.max(start[1] - top, 0), last = Math.min(end[1] - top, term.rows - 1);
    let mixed = false;
    for (let y = first; y <= last && !mixed; y++) mixed = !!rows!.children[y]?.classList.contains(BIDI_ROW);
    if (!mixed) return; // xterm's own boxes are right
    const { width, height } = render!.dimensions.css.cell;
    const boxes = document.createDocumentFragment();
    const add = (y: number, left: number, right: number) => {
      if (right <= left) return;
      const el = document.createElement('div');
      el.style.top = `${y * height}px`;
      el.style.height = `${height}px`;
      el.style.left = `${left}px`;
      el.style.width = `${right - left}px`;
      boxes.appendChild(el);
    };
    for (let y = first; y <= last; y++) {
      const from = block || y + top === start[1] ? start[0] : 0;
      const to = block || y + top === end[1] ? end[0] : term.cols;
      const map = mapRow(y);
      if (map) for (const b of selectionBoxes(map.cells, from, to)) add(y, b.left, b.right);
      else add(y, from * width, to * width);
    }
    layer!.replaceChildren(boxes);
  }

  // The first span of the painting each row was last checked for: a row that
  // was not repainted (termRowCache.ts) keeps its direction.
  const checked = new WeakMap<HTMLElement, ChildNode | null>();
  const renderRows = renderer.renderRows.bind(renderer);
  renderer.renderRows = (start, end) => {
    renderRows(start, end);
    if (!active()) return;
    for (let y = start; y <= end; y++) {
      const row = rows.children[y] as HTMLElement | undefined;
      if (!row || (checked.has(row) && checked.get(row) === row.firstChild)) continue;
      checked.set(row, row.firstChild);
      const text = row.textContent ?? '', bidi = RTL_CHAR.test(text);
      row.classList.toggle(BIDI_ROW, bidi);
      row.style.direction = bidi && rtlBase(text) ? 'rtl' : '';
    }
    // New output can move the selected characters of a right-to-left row.
    if (selection && !painting) paintSelection();
  };
  const selectionChanged = renderer.handleSelectionChanged.bind(renderer);
  renderer.handleSelectionChanged = (start, end, block) => {
    selection = start && end ? { start: [...start], end: [...end], block } : null;
    painting = true;
    try { selectionChanged(start, end, block); } finally { painting = false; }
    paintSelection();
  };
  renderer.renderRows(0, term.rows - 1);
}
