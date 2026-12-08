// Rectangular cell-range selection in the results grid, over VIEW positions
// (`r` = viewRows index, `c` = display column), and its TSV copy. Pure, so
// node tests import it; GridView owns the anchor / cursor state and painting.

export interface GridPos {
  r: number;
  c: number;
}
export interface GridRange {
  r0: number;
  r1: number;
  c0: number;
  c1: number;
}

/** The rectangle between the anchor and the cursor; null for a single cell. */
export function cellRange(anchor: GridPos | null, cursor: GridPos | null): GridRange | null {
  if (!anchor || !cursor || (anchor.r === cursor.r && anchor.c === cursor.c)) return null;
  return {
    r0: Math.min(anchor.r, cursor.r),
    r1: Math.max(anchor.r, cursor.r),
    c0: Math.min(anchor.c, cursor.c),
    c1: Math.max(anchor.c, cursor.c),
  };
}

/** One TSV field as spreadsheets read it: NULL is an empty field, an empty
 *  string is `""`, and a tab, line break or quote is quoted with `"` doubled. */
function tsvField(v: unknown, text: (v: unknown) => string): string {
  if (v === null || v === undefined) return '';
  const s = text(v);
  return s === '' || /[\t\r\n"]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s; // not-sql: a TSV field
}

/** One TSV line of `row` (the whole-result "Copy as TSV" uses it too, so a
 *  multi-line value survives the trip through a spreadsheet). */
export function tsvLine(row: readonly unknown[], text: (v: unknown) => string): string {
  return row.map((v) => tsvField(v, text)).join('\t');
}

/** The range as TSV: rows from `rowAt` (view position → row values), columns
 *  in display order (`cols` maps a display position to a result column). */
export function rangeTsv(
  g: GridRange,
  rowAt: (r: number) => readonly unknown[] | undefined,
  cols: readonly number[],
  text: (v: unknown) => string,
): string {
  const lines: string[] = [];
  for (let r = g.r0; r <= g.r1; r++) {
    const row = rowAt(r) ?? [];
    lines.push(tsvLine(cols.slice(g.c0, g.c1 + 1).map((ci) => row[ci]), text));
  }
  return lines.join('\n');
}

/** Where a navigation key moves the cursor from `cur` (`fresh`: no cursor
 *  yet, so the first arrow lands on the first row / column) in an `nRows` ×
 *  `nCols` grid, before clamping; null for any other key. ⌘/Ctrl + an arrow
 *  jumps to that edge, ⌘/Ctrl + Home / End to the first / last cell. */
export function navTarget(key: string, mod: boolean, cur: GridPos, fresh: boolean, nRows: number, nCols: number, page: number): GridPos | null {
  const [lastR, lastC] = [nRows - 1, nCols - 1];
  switch (key) {
    case 'ArrowDown': return { r: mod ? lastR : fresh ? 0 : cur.r + 1, c: cur.c };
    case 'ArrowUp': return { r: mod ? 0 : cur.r - 1, c: cur.c };
    case 'ArrowRight': return { r: cur.r, c: mod ? lastC : fresh ? 0 : cur.c + 1 };
    case 'ArrowLeft': return { r: cur.r, c: mod ? 0 : cur.c - 1 };
    case 'Home': return { r: mod ? 0 : cur.r, c: 0 };
    case 'End': return { r: mod ? lastR : cur.r, c: lastC };
    case 'PageDown': return { r: cur.r + page, c: cur.c };
    case 'PageUp': return { r: cur.r - page, c: cur.c };
  }
  return null;
}

/** The cell `step` (±1) away from `at` in reading order (wrapping across rows
 *  of an `nRows` × `nCols` grid) that passes `ok`; null past either end. */
export function nextCell(at: GridPos, step: 1 | -1, nRows: number, nCols: number, ok: (p: GridPos) => boolean): GridPos | null {
  for (let i = at.r * nCols + at.c + step; i >= 0 && i < nRows * nCols; i += step) {
    const p = { r: Math.floor(i / nCols), c: i % nCols };
    if (ok(p)) return p;
  }
  return null;
}

/** Mark the mounted body cells inside `g` (`in-range` + `aria-selected`),
 *  clearing the previous range; `vpos` maps a cell's liveRows index (`data-r`)
 *  to its view position. */
export function paintRange(el: HTMLElement, g: GridRange | null, vpos: ReadonlyMap<number, number>): void {
  for (const td of el.querySelectorAll('tbody td.in-range')) {
    td.classList.remove('in-range');
    td.removeAttribute('aria-selected');
  }
  if (!g) return;
  for (const td of el.querySelectorAll<HTMLTableCellElement>('tbody td[data-p]')) {
    const r = vpos.get(Number(td.dataset.r));
    const p = Number(td.dataset.p);
    if (r === undefined || r < g.r0 || r > g.r1 || p < g.c0 || p > g.c1) continue;
    td.classList.add('in-range');
    td.setAttribute('aria-selected', 'true');
  }
}

/** Move the keyboard ring (`kbd-focus`) to the cell at liveRows index `r`,
 *  display position `c`. With a column `name` (null in mini grids) the cell
 *  also gets `id` and an `aria-label` ("id: 42") for the frame's
 *  `aria-activedescendant`; returns that id, or undefined. */
export function paintFocus(el: HTMLElement, r: number | null, c: number | undefined, name: string | null, id: string): string | undefined {
  for (const td of el.querySelectorAll('tbody td.kbd-focus')) {
    td.classList.remove('kbd-focus');
    if (td.id === id) {
      td.removeAttribute('id');
      td.removeAttribute('aria-label');
    }
  }
  if (r === null || c === undefined) return undefined;
  const td = el.querySelector<HTMLTableCellElement>(`tbody td[data-r="${r}"][data-p="${c}"]`);
  if (!td) return undefined;
  td.classList.add('kbd-focus');
  if (name === null) return undefined;
  const value = (td.textContent ?? '').trim().slice(0, 200);
  td.id = id;
  td.setAttribute('aria-colindex', String(c + 2)); // column 1 is the row number
  td.setAttribute('aria-label', name ? `${name}: ${value || 'empty'}` : value);
  return id;
}
