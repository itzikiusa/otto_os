import { formatNumber } from '../../lib/intlCache.ts';
// Paste TSV from a spreadsheet over the results grid as parked drafts
// (C-270). Pure parsing and mapping, so node tests import it; GridView owns
// the keypress and parks each cell through EditFlow (nothing is written until
// Review & apply), and the whole paste is one undo step.
import { plural } from '../../lib/plural.ts';
import type { GridPos, GridRange } from './grid-range';

export const PASTE_MAX_ROWS = 100_000;
export const PASTE_MAX_CELLS = 1_000_000;

/** Spreadsheet TSV → rows of fields; an empty or bare `NULL` unquoted field is
 *  null (NULL, the way the grid copies it) and a quoted `""` is the empty string. A field
 *  is quoted only when `"` is its first character (`""` inside is a quote, and
 *  the closing quote counts only before a tab, a line break or the end); an
 *  unclosed quote re-parses the whole text unquoted, so one stray `"` cannot
 *  swallow the rows after it. \r\n, \r and \n end a row; a final line break
 *  adds no row. Throws a RangeError past the row / cell caps. */
export function parseTsv(text: string, quoting = true): (string | null)[][] {
  const rows: (string | null)[][] = [];
  let row: (string | null)[] = [];
  let f = '';
  let start = true; // nothing of the current field read yet
  let quoted = false;
  let cells = 0;
  const endField = (): void => {
    if (rows.length >= PASTE_MAX_ROWS || ++cells > PASTE_MAX_CELLS)
      throw new RangeError(`The clipboard holds more than ${formatNumber(PASTE_MAX_ROWS)} rows or ${formatNumber(PASTE_MAX_CELLS)} cells`);
    row.push((f === '' || f === 'NULL') && !quoted ? null : f);
    [f, start, quoted] = ['', true, false];
  };
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quoting && start && ch === '"') {
      let j = i + 1;
      for (;;) {
        const q = text.indexOf('"', j);
        if (q < 0) return parseTsv(text, false);
        f += text.slice(j, q);
        const nx = text[q + 1];
        if (nx === '"') [f, j] = [f + '"', q + 2];
        else if (nx === undefined || nx === '\t' || nx === '\n' || nx === '\r') { i = q; break; }
        else [f, j] = [f + '"', q + 1];
      }
      [start, quoted] = [false, true];
    } else if (ch === '\t') endField();
    else if (ch === '\n' || ch === '\r') {
      if (ch === '\r' && text[i + 1] === '\n') i++;
      endField();
      rows.push(row);
      row = [];
    } else [f, start] = [f + ch, false];
  }
  if (!start || row.length) {
    endField();
    rows.push(row);
  }
  return rows;
}

/** The grid's last single-cell copy (C-288): its clipboard text can't tell
 *  NULL from '' (both are empty), so the value is kept beside it. */
let copied: { text: string; value: string | null } | null = null;
/** A range may have the same text as an earlier single cell containing a tab. */
export function forgetCopy(): void { copied = null; }
export function rememberCopy(text: string, value: string | null): void {
  copied = { text, value };
}
/** Clipboard text → the block to paste: the grid's own single-cell copy comes
 *  back exactly (line-ending differences ignored), anything else is TSV. */
export function clipboardBlock(text: string): (string | null)[][] {
  const norm = (s: string) => s.replace(/\r\n?/g, '\n').replace(/\n$/, '');
  return copied && norm(copied.text) === norm(text) ? [[copied.value]] : parseTsv(text);
}

export interface PastePlan {
  /** View row / display column → the pasted field (null = NULL). */
  cells: { r: number; c: number; value: string | null }[];
  /** Target cells that cannot take a typed value (key, binary, JSON). */
  skipped: number;
  /** Clipboard rows below the last row, and cells past the last column. */
  rowsLeft: number;
  clipped: number;
}

/** Map `block` onto an `nRows` × `nCols` grid from `at`; a single value
 *  fills the whole `fill` range instead. Nothing is dropped silently: rows and
 *  columns past the edges and cells `editable` refuses are counted. */
export function planPaste(
  block: (string | null)[][],
  at: GridPos,
  fill: GridRange | null,
  nRows: number,
  nCols: number,
  editable: (p: GridPos) => boolean,
): PastePlan {
  const plan: PastePlan = { cells: [], skipped: 0, rowsLeft: 0, clipped: 0 };
  const one = block.length === 1 && block[0].length === 1 && fill;
  const area = one ? fill : { r0: at.r, c0: at.c, r1: at.r + block.length - 1, c1: at.c + block.reduce((n, b) => Math.max(n, b.length), 0) - 1 };
  for (let r = area.r0; r <= area.r1; r++) {
    if (r >= nRows) { plan.rowsLeft = area.r1 - r + 1; break; }
    const src = one ? block[0] : block[r - area.r0];
    const end = one ? area.c1 : area.c0 + src.length - 1;
    for (let c = area.c0; c <= end; c++) {
      const value = one ? src[0] : src[c - area.c0];
      if (value === undefined) continue;
      if (c >= nCols) plan.clipped++;
      else if (!editable({ r, c })) plan.skipped++;
      else plan.cells.push({ r, c, value });
    }
  }
  return plan;
}

/** What the paste toast adds about cells that were not parked, or null. */
export function pasteNote(p: PastePlan): string | null {
  const parts = [
    p.rowsLeft ? `${plural(p.rowsLeft, 'clipboard row')} did not fit` : '',
    p.clipped ? `${p.clipped} past the last column` : '',
    p.skipped ? `${plural(p.skipped, 'read-only cell')} skipped` : '',
  ].filter(Boolean);
  return parts.length ? parts.join(' · ') : null;
}

/** ⌘V on the focused grid frame: WebKit fires no `paste` on a non-editable
 *  element (its Paste menu item stays disabled), so lend this one keypress a
 *  hidden textarea, hand its pasted text over and give focus back. */
export function catchPaste(frame: HTMLElement, onText: (text: string) => void): void {
  const ta = document.createElement('textarea');
  ta.setAttribute('aria-hidden', 'true');
  ta.style.cssText = 'position:fixed;inset-block-start:0;inline-size:1px;block-size:1px;opacity:0';
  let open = true;
  const done = (): void => {
    if (!open) return;
    open = false; // remove() fires blur, which calls done again
    ta.remove();
    frame.focus({ preventScroll: true });
  };
  ta.addEventListener('paste', (e) => {
    e.preventDefault();
    done();
    onText(e.clipboardData?.getData('text/plain') ?? '');
  });
  ta.addEventListener('blur', done);
  document.body.append(ta);
  ta.focus({ preventScroll: true });
  setTimeout(done, 500); // no paste came (an empty clipboard)
}
