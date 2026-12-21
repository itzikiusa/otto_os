// Imperative DOM for GridView's body cells. A scroll step swaps ~12 rows × N
// columns in and out; as Svelte markup every cell cost an each-item, an
// if-chain block + branch, five `{@const}` deriveds and a template effect (a
// dozen reactive nodes, ×2 in dev) — ~7 ms of a 300 px step at 100k × 30.
// GridView now renders the <tr> + row-number cell in Svelte and fills the
// data cells from here inside ONE attachment effect per row, so a step creates
// plain elements only. The markup is exactly what the template produced
// (classes, titles, data-r/c/p/k, NULL glyph, expand button, <mark> hits);
// GridView's styles address these nodes through `:global(…)` under `.grid`.
import {
  CELL_MAX,
  SET_EMPTY,
  SET_NULL,
  cellDisplay,
  cellStr,
  clip,
  isComplex,
  previewJson,
} from './results-format';
import { highlightParts, type ColumnKind } from './grid-format';
import type { EditFlow } from './EditFlow.svelte';

export interface CellOpts {
  kind: ColumnKind;
  /** Column is inline-editable (flow.isEditableCell). */
  editable: boolean;
  widthCh: number;
  /** Parked whole-cell draft for this cell, if any. */
  pv: string | undefined;
  /** A path-level change is parked under this column (Vertical view ops). */
  pendingUnder: boolean;
  /** Lower-cased toolbar search while it filters, else null. */
  needle: string | null;
  expandJson: boolean;
  /** The keyboard cell cursor sits here. */
  focused: boolean;
  /** Pinned column sticky inline-start offset (in ch), or null when not pinned. */
  pinLeftCh?: number | null;
}

export function widthStyle(ch: number, pinLeftCh?: number | null): string {
  const base = `width:${ch}ch; max-width:${ch}ch;`;
  return pinLeftCh != null ? `${base} inset-inline-start:calc(var(--rn-w) + ${pinLeftCh}ch);` : base;
}

const TITLE_DRAFT = 'Pending change — Review & apply (bar below) writes it; double-click to keep editing';
const TITLE_NESTED = 'Nested change pending — Review & apply (bar below) writes it; see the Vertical view';

let expandProto: HTMLButtonElement | null = null;
function expandButton(): Node {
  if (!expandProto) {
    expandProto = document.createElement('button');
    expandProto.className = 'cell-expand';
    expandProto.title = 'Expand value';
    expandProto.setAttribute('aria-label', 'Expand value');
  }
  return expandProto.cloneNode(false);
}

/** Text with each line break shown as a dim ↵, so a multi-line value stays one visible line. */
function withBreaks(s: string): (string | HTMLSpanElement)[] {
  return s.split(/\r\n|\r|\n/).flatMap((p, i) => (i ? [glyph('↵', 'nl-glyph'), p] : [p]));
}

function glyph(text: string, cls = 'null-glyph'): HTMLSpanElement {
  const s = document.createElement('span');
  s.className = cls;
  s.textContent = text;
  return s;
}

/** One data cell (every non-editing case of the old template's if-chain). */
export function buildCell(v: unknown, idx: number, ci: number, pos: number, o: CellOpts): HTMLTableCellElement {
  const td = document.createElement('td');
  let cls = 'cell';
  let k: string;
  if (o.pv !== undefined) {
    cls += ' dirty';
    if (o.kind === 'num') cls += ' num';
    td.title = TITLE_DRAFT;
    k = 'd';
    if (o.pv === '' || o.pv === SET_NULL) td.append(glyph('NULL'));
    else if (o.pv === SET_EMPTY) td.append(glyph("''"));
    else td.append(...withBreaks(clip(o.pv)));
  } else if (o.pendingUnder) {
    cls += ' dirty';
    td.title = TITLE_NESTED;
    k = 'u';
    td.append(v === null || v === undefined ? '' : isComplex(v) ? clip(previewJson(v)) : clip(cellStr(v)));
  } else if (v === null || v === undefined) {
    cls += ' null';
    if (o.kind === 'num') cls += ' num';
    if (o.editable) cls += ' editable';
    td.title = 'NULL';
    k = 'n';
    td.append(glyph('NULL'));
  } else if (isComplex(v)) {
    cls += ' json';
    if (o.expandJson) cls += ' wrap';
    td.title = 'Click to select · Enter to expand';
    k = 'j';
    td.append(clip(previewJson(v, CELL_MAX, o.expandJson)), expandButton());
  } else {
    if (o.kind === 'num') cls += ' num';
    if (o.kind === 'bool') cls += ' bool';
    if (o.editable) cls += ' editable';
    k = 'p';
    const text = cellDisplay(v);
    if (v === '') {
      cls += ' empty-str';
      td.title = 'Empty string ("")';
      td.append(glyph('empty', 'empty-glyph'));
    } else if (o.needle) {
      for (const part of highlightParts(text, o.needle)) {
        if (part.hit) {
          const m = document.createElement('mark');
          m.append(...withBreaks(part.t));
          td.append(m);
        } else td.append(...withBreaks(part.t));
      }
    } else td.append(...withBreaks(text));
    td.append(expandButton());
  }
  if (o.pinLeftCh != null) cls += ' pinned';
  if (o.focused) cls += ' kbd-focus';
  td.className = cls;
  td.setAttribute('style', widthStyle(o.widthCh, o.pinLeftCh));
  td.dataset.r = String(idx);
  td.dataset.c = String(ci);
  td.dataset.p = String(pos);
  td.dataset.k = k;
  return td;
}

/** Whether two row signatures hold the same values, element by element. */
export function sameSig(a: unknown[], b: unknown[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

/** A spacer cell standing for `span` columns outside the column window. */
export function hpadCell(span: number): HTMLTableCellElement {
  const td = document.createElement('td');
  td.className = 'hpad';
  td.colSpan = span;
  td.setAttribute('aria-hidden', 'true');
  td.dataset.findSkip = '';
  return td;
}

/** The open inline editor (an `<input>` over the cell): typing writes
 *  `flow.editing`, Tab / Shift+Tab hand over to `onTab` after committing,
 *  other keys go to `flow.onEditKeydown`, and leaving it commits this cell
 *  only (after Tab the next cell's editor is already open). */
export function editorCell(flow: EditFlow, ci: number, pos: number, style: string, onTab: (rowIdx: number, step: 1 | -1) => void, focus: (input: HTMLInputElement) => void): HTMLTableCellElement {
  const td = document.createElement('td');
  td.className = 'cell editing';
  td.dataset.p = String(pos);
  td.setAttribute('style', style);
  const input = document.createElement('input');
  input.className = 'cell-input mono';
  input.value = flow.editing?.value ?? '';
  const members = flow.enumOf(ci); // C-282: ENUM / SET members as suggestions (a value outside them is refused on commit)
  if (members) {
    const list = td.appendChild(document.createElement('datalist'));
    list.id = `cell-enum-${ci}`;
    list.append(...members.map((v) => new Option(v)));
    input.setAttribute('list', list.id);
  }
  input.addEventListener('input', () => {
    if (flow.editing) flow.editing.value = input.value;
  });
  const mine = flow.editing;
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Tab' && mine) {
      e.preventDefault();
      if (flow.commitEdit()) onTab(mine.rowIdx, e.shiftKey ? -1 : 1);
    } else flow.onEditKeydown(e);
    input.toggleAttribute('aria-invalid', !!flow.editError && flow.editing === mine);
  });
  input.addEventListener('blur', () => { if (flow.editing?.rowIdx === mine?.rowIdx && flow.editing?.colIdx === ci) flow.commitEdit(); });
  td.append(input);
  focus(input);
  return td;
}
