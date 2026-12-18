// Sparse JSONL + offset-indexed RFC-4180 CSV/TSV model for `IdeCsvView.svelte`:
// - Keeps JSONL records sparse so 10k records x 10k keys never densifies 100M cells
// - Preserves record character offsets for O(record) single-cell text patches
// - Stores inverse structural undo/redo entries capped by retained bytes & count

import {
  parseCsvLineSpans,
  type CsvDelimiter,
} from '../../../lib/components/cm-ide-csv';
import { safeJsonParseResult } from '../../../lib/safeJson.ts';

export interface SparseCsvTable {
  isJsonl: boolean;
  delimiter: CsvDelimiter;
  firstRowHeader: boolean;
  headers: string[];
  /** Dense rows for CSV/TSV; empty when `isJsonl` (uses `jsonlRecords`). */
  rows: string[][];
  rowStartLines: number[];
  /** Raw JSONL objects kept sparse; materialized only for visible cells. */
  jsonlRecords: Array<Record<string, unknown> | null>;
  /** Exact character spans `[from, to]` in `content` for each data row (CSV/TSV or JSONL). */
  rowOffsets: Array<{ from: number; to: number }>;
}

export type GridUndoEntry =
  | { kind: 'cell'; rowIdx: number; colIdx: number; prev: string; next: string; bytes: number }
  | { kind: 'addRow'; rowIdx: number; row: string[]; bytes: number }
  | { kind: 'deleteRow'; rowIdx: number; row: string[]; bytes: number; /** JSONL: the record as parsed, restored as-is. */ record?: Record<string, unknown> | null }
  | { kind: 'addCol'; colIdx: number; header: string; bytes: number };

export function formatRfc4180Cell(val: string, delim: CsvDelimiter): string {
  if (val.includes('"') || val.includes('\n') || val.includes('\r') || val.includes(delim)) {
    return `"${val.replace(/"/g, '""')}"`;
  }
  return val;
}

function splitCsvRecordSpans(text: string, delimiter: CsvDelimiter): Array<{ from: number; to: number; startLine: number }> {
  if (!text) return [];
  const records: Array<{ from: number; to: number; startLine: number }> = [];
  const n = text.length;
  let inQuotes = false;
  let atFieldStart = true;
  let line = 1;
  let recStart = 0;
  let recStartLine = 1;

  for (let i = 0; i < n; i++) {
    const ch = text[i];
    if (inQuotes) {
      if (ch === '"') {
        if (i + 1 < n && text[i + 1] === '"') i++;
        else inQuotes = false;
      } else if (ch === '\r') {
        if (i + 1 < n && text[i + 1] === '\n') i++;
        line++;
      } else if (ch === '\n') {
        line++;
      }
      continue;
    }
    if (atFieldStart && ch === '"') { inQuotes = true; atFieldStart = false; continue; }
    if (ch === delimiter) { atFieldStart = true; continue; }
    if (ch === '\r' || ch === '\n') {
      records.push({ from: recStart, to: i, startLine: recStartLine });
      if (ch === '\r' && i + 1 < n && text[i + 1] === '\n') i++;
      line++;
      recStart = i + 1;
      recStartLine = line;
      atFieldStart = true;
      continue;
    }
    atFieldStart = false;
  }
  if (recStart < n) records.push({ from: recStart, to: n, startLine: recStartLine });
  while (records.length > 0 && records[records.length - 1].from === records[records.length - 1].to) {
    records.pop();
  }
  return records;
}

export function formatJsonlCellValue(v: unknown): string {
  if (v === undefined || v === null) return '';
  return typeof v === 'object' ? JSON.stringify(v) : String(v);
}

export function parseSparseTable(
  content: string,
  opts: { isJsonl: boolean; delimiter: CsvDelimiter; firstRowHeader: boolean },
): SparseCsvTable {
  if (!content.trim()) {
    return {
      isJsonl: opts.isJsonl, delimiter: opts.delimiter, firstRowHeader: opts.firstRowHeader,
      headers: ['col_1'], rows: [], rowStartLines: [], jsonlRecords: [], rowOffsets: [],
    };
  }

  if (opts.isJsonl) {
    const keySet = new Set<string>();
    const jsonlRecords: Array<Record<string, unknown> | null> = [];
    const rowStartLines: number[] = [];
    const rowOffsets: Array<{ from: number; to: number }> = [];
    let pos = 0;
    let lineNo = 1;
    const len = content.length;
    while (pos < len) {
      const nl = content.indexOf('\n', pos);
      const rawEnd = nl === -1 ? len : (nl > pos && content[nl - 1] === '\r' ? nl - 1 : nl);
      const line = content.slice(pos, rawEnd);
      const t = line.trim();
      if (t) {
        rowStartLines.push(lineNo);
        rowOffsets.push({ from: pos, to: rawEnd });
        const res = safeJsonParseResult<unknown>(t);
        if (res.ok) {
          const obj = res.value;
          if (obj && typeof obj === 'object' && !Array.isArray(obj)) {
            const rec = obj as Record<string, unknown>;
            jsonlRecords.push(rec);
            for (const k of Object.keys(rec)) keySet.add(k);
          } else {
            jsonlRecords.push({ value: obj });
            keySet.add('value');
          }
        } else {
          jsonlRecords.push({ _raw: t });
          keySet.add('_raw');
        }
      }
      if (nl === -1) break;
      pos = nl + 1;
      lineNo++;
    }
    const headers = keySet.size > 0 ? [...keySet] : (jsonlRecords.length ? ['value'] : ['col_1']);
    return {
      isJsonl: true, delimiter: opts.delimiter, firstRowHeader: opts.firstRowHeader,
      headers, rows: [], rowStartLines, jsonlRecords, rowOffsets,
    };
  }

  const spans = splitCsvRecordSpans(content, opts.delimiter);
  if (spans.length === 0) {
    return {
      isJsonl: false, delimiter: opts.delimiter, firstRowHeader: opts.firstRowHeader,
      headers: ['col_1'], rows: [], rowStartLines: [], jsonlRecords: [], rowOffsets: [],
    };
  }
  const parseCells = (s: { from: number; to: number }) =>
    parseCsvLineSpans(content.slice(s.from, s.to), opts.delimiter, 0).map((c) => c.value);

  if (!opts.firstRowHeader) {
    let maxCols = 1;
    const rows = new Array<string[]>(spans.length);
    const rowStartLines = new Array<number>(spans.length);
    for (let i = 0; i < spans.length; i++) {
      const c = parseCells(spans[i]);
      if (c.length > maxCols) maxCols = c.length;
      rows[i] = c;
      rowStartLines[i] = spans[i].startLine;
    }
    const headers = Array.from({ length: maxCols }, (_, i) => `col_${i + 1}`);
    return {
      isJsonl: false, delimiter: opts.delimiter, firstRowHeader: false,
      headers, rows, rowStartLines, jsonlRecords: [], rowOffsets: spans.map((s) => ({ from: s.from, to: s.to })),
    };
  }

  const headerCells = parseCells(spans[0]).map((v, i) => v || `col_${i + 1}`);
  let maxCols = Math.max(1, headerCells.length);
  const dataLen = Math.max(0, spans.length - 1);
  const rows = new Array<string[]>(dataLen);
  const rowStartLines = new Array<number>(dataLen);
  const rowOffsets = new Array<{ from: number; to: number }>(dataLen);
  for (let i = 1; i < spans.length; i++) {
    const c = parseCells(spans[i]);
    if (c.length > maxCols) maxCols = c.length;
    rows[i - 1] = c;
    rowStartLines[i - 1] = spans[i].startLine;
    rowOffsets[i - 1] = { from: spans[i].from, to: spans[i].to };
  }
  const headers = [...headerCells];
  while (headers.length < maxCols) headers.push(`col_${headers.length + 1}`);
  return {
    isJsonl: false, delimiter: opts.delimiter, firstRowHeader: true,
    headers, rows, rowStartLines, jsonlRecords: [], rowOffsets,
  };
}

export function tableRowCount(t: SparseCsvTable): number {
  return t.isJsonl ? t.jsonlRecords.length : t.rows.length;
}

export function getTableCell(t: SparseCsvTable, rowIdx: number, colIdx: number): string {
  if (t.isJsonl) {
    const rec = t.jsonlRecords[rowIdx];
    const h = t.headers[colIdx];
    if (!rec || !h) return '';
    return formatJsonlCellValue(rec[h]);
  }
  return t.rows[rowIdx]?.[colIdx] ?? '';
}

export function getTableRow(t: SparseCsvTable, rowIdx: number): string[] {
  if (!t.isJsonl) return t.headers.map((_, c) => t.rows[rowIdx]?.[c] ?? '');
  return t.headers.map((_, c) => getTableCell(t, rowIdx, c));
}

export function rowMatchesFilter(t: SparseCsvTable, rowIdx: number, qLower: string): boolean {
  if (!qLower) return true;
  if (t.isJsonl) {
    const rec = t.jsonlRecords[rowIdx];
    if (!rec) return false;
    for (const v of Object.values(rec)) {
      if (formatJsonlCellValue(v).toLowerCase().includes(qLower)) return true;
    }
    return false;
  }
  const row = t.rows[rowIdx];
  return Boolean(row && row.some((c) => c.toLowerCase().includes(qLower)));
}

/** Selection is a source row index, which can disappear after filtering or deletion. */
export function csvDeleteTarget(visibleRowIndices: readonly number[], selectedRow: number): number | null {
  return visibleRowIndices.includes(selectedRow) ? selectedRow : null;
}

/** Aggregate the selected column over the filtered row indices. */
export function csvColumnStats(table: SparseCsvTable, visibleRowIndices: readonly number[], selectedCol: number) {
  const col = Math.min(selectedCol, Math.max(0, table.headers.length - 1));
  const colName = table.headers[col] ?? `col_${col + 1}`;
  const uniq = new Set<string>();
  let nonEmpty = 0;
  let numCount = 0;
  let sum = 0;
  let correction = 0;
  let min = Infinity;
  let max = -Infinity;
  for (const rowIdx of visibleRowIndices) {
    const raw = getTableCell(table, rowIdx, col).trim();
    if (!raw) continue;
    nonEmpty++;
    uniq.add(raw);
    const n = Number(raw);
    if (Number.isFinite(n)) {
      numCount++;
      // Neumaier summation retains small amounts when sorting places them
      // between large positive and negative values.
      const next = sum + n;
      if (Number.isFinite(next)) {
        correction += Math.abs(sum) >= Math.abs(n) ? (sum - next) + n : (n - next) + sum;
      }
      sum = next;
      if (n < min) min = n;
      if (n > max) max = n;
    }
  }
  sum += correction;
  return {
    colName,
    nonEmpty,
    unique: uniq.size,
    numeric: numCount > 0,
    min: numCount > 0 ? min : null,
    max: numCount > 0 ? max : null,
    sum: numCount > 0 ? Number(sum.toFixed(4)) : null,
    avg: numCount > 0 ? Number((sum / numCount).toFixed(4)) : null,
  };
}

export function serializeSparseTable(t: SparseCsvTable): string {
  if (t.isJsonl) {
    return `${t.jsonlRecords.map((rec) => JSON.stringify(rec ?? {})).join('\n')}\n`;
  }
  const lines: string[] = [];
  if (t.firstRowHeader) {
    lines.push(t.headers.map((h) => formatRfc4180Cell(h, t.delimiter)).join(t.delimiter));
  }
  for (let i = 0; i < t.rows.length; i++) {
    const r = t.rows[i];
    const cells: string[] = [];
    for (let c = 0; c < t.headers.length; c++) cells.push(formatRfc4180Cell(r[c] ?? '', t.delimiter));
    lines.push(cells.join(t.delimiter));
  }
  return lines.length > 0 ? `${lines.join('\n')}\n` : '';
}

function encodeJsonlValue(raw: string): unknown {
  if (raw === '') return '';
  const num = Number(raw);
  return Number.isFinite(num) && String(num) === raw ? num : raw;
}

/** Patch a single cell directly in `content` at the row's recorded character span,
 *  mutating `table` in place and shifting downstream offsets without a full reparse. */
export function patchCellLocally(
  table: SparseCsvTable,
  content: string,
  rowIdx: number,
  colIdx: number,
  nextVal: string,
): { nextContent: string } {
  const span = table.rowOffsets[rowIdx];
  if (table.isJsonl) {
    const h = table.headers[colIdx];
    const rec = { ...(table.jsonlRecords[rowIdx] ?? {}) };
    if (h) {
      if (nextVal === '') delete rec[h];
      else rec[h] = encodeJsonlValue(nextVal);
    }
    table.jsonlRecords[rowIdx] = rec;
    if (!span) return { nextContent: serializeSparseTable(table) };
    const replacement = JSON.stringify(rec);
    const delta = replacement.length - (span.to - span.from);
    const nextContent = `${content.slice(0, span.from)}${replacement}${content.slice(span.to)}`;
    span.to += delta;
    for (let i = rowIdx + 1; i < table.rowOffsets.length; i++) {
      table.rowOffsets[i].from += delta;
      table.rowOffsets[i].to += delta;
    }
    return { nextContent };
  }

  const rowCopy = [...(table.rows[rowIdx] ?? [])];
  while (rowCopy.length <= colIdx) rowCopy.push('');
  rowCopy[colIdx] = nextVal;
  table.rows[rowIdx] = rowCopy;

  if (!span) return { nextContent: serializeSparseTable(table) };
  const rawRec = content.slice(span.from, span.to);
  const cellSpans = parseCsvLineSpans(rawRec, table.delimiter, 0);
  let nextRec: string;
  if (colIdx < cellSpans.length) {
    const cs = cellSpans[colIdx];
    nextRec = `${rawRec.slice(0, cs.from)}${formatRfc4180Cell(nextVal, table.delimiter)}${rawRec.slice(cs.to)}`;
  } else {
    // `x,` already parses to two cells: one delimiter per missing cell before `colIdx`.
    nextRec = `${rawRec}${table.delimiter.repeat(colIdx - cellSpans.length + 1)}${formatRfc4180Cell(nextVal, table.delimiter)}`;
  }
  const delta = nextRec.length - (span.to - span.from);
  const nextContent = `${content.slice(0, span.from)}${nextRec}${content.slice(span.to)}`;
  span.to += delta;
  for (let i = rowIdx + 1; i < table.rowOffsets.length; i++) {
    table.rowOffsets[i].from += delta;
    table.rowOffsets[i].to += delta;
  }
  return { nextContent };
}

export function estimateUndoEntryBytes(entry: GridUndoEntry): number {
  if (entry.kind === 'cell') return (entry.prev.length + entry.next.length) * 2 + 64;
  if (entry.kind === 'addCol') return entry.header.length * 2 + 48;
  let sum = entry.kind === 'deleteRow' && entry.record ? 64 + JSON.stringify(entry.record).length * 2 : 64;
  for (let i = 0; i < entry.row.length; i++) sum += entry.row[i].length * 2 + 16;
  return sum;
}

export function pushBoundedUndo(
  stack: GridUndoEntry[],
  otherStack: readonly GridUndoEntry[],
  entry: GridUndoEntry,
  maxEntries = 24,
  maxBytes = 4 * 1024 * 1024,
): GridUndoEntry[] {
  const next = [...stack, entry];
  while (next.length > maxEntries) next.shift();
  let totalBytes = 0;
  for (let i = 0; i < next.length; i++) totalBytes += next[i].bytes;
  for (let i = 0; i < otherStack.length; i++) totalBytes += otherStack[i].bytes;
  while (next.length > 1 && totalBytes > maxBytes) {
    const dropped = next.shift();
    if (dropped) totalBytes -= dropped.bytes;
  }
  return next;
}

export function insertRowInTable(table: SparseCsvTable, rowIdx: number, row: string[]): void {
  if (table.isJsonl) {
    const rec: Record<string, unknown> = {};
    table.headers.forEach((h, c) => {
      const v = row[c] ?? '';
      if (v !== '') rec[h] = encodeJsonlValue(v);
    });
    table.jsonlRecords.splice(rowIdx, 0, rec);
  } else {
    table.rows.splice(rowIdx, 0, [...row]);
  }
}

export function removeRowInTable(table: SparseCsvTable, rowIdx: number): void {
  if (table.isJsonl) table.jsonlRecords.splice(rowIdx, 1);
  else table.rows.splice(rowIdx, 1);
}

export type NewGridUndoEntry =
  | Omit<Extract<GridUndoEntry, { kind: 'cell' }>, 'bytes'>
  | Omit<Extract<GridUndoEntry, { kind: 'addRow' }>, 'bytes'>
  | Omit<Extract<GridUndoEntry, { kind: 'deleteRow' }>, 'bytes'>
  | Omit<Extract<GridUndoEntry, { kind: 'addCol' }>, 'bytes'>;

export function makeUndoEntry(entry: NewGridUndoEntry): GridUndoEntry {
  const full = { ...entry, bytes: 0 } as GridUndoEntry;
  full.bytes = estimateUndoEntryBytes(full);
  return full;
}

export function applyGridUndoEntry(
  table: SparseCsvTable,
  content: string,
  entry: GridUndoEntry,
  dir: 'undo' | 'redo',
): { nextContent: string; structural: boolean } {
  if (entry.kind === 'cell') {
    const val = dir === 'undo' ? entry.prev : entry.next;
    return { ...patchCellLocally(table, content, entry.rowIdx, entry.colIdx, val), structural: false };
  }
  if (entry.kind === 'addRow') {
    if (dir === 'undo') removeRowInTable(table, entry.rowIdx);
    else insertRowInTable(table, entry.rowIdx, entry.row);
  } else if (entry.kind === 'deleteRow') {
    if (dir === 'redo') removeRowInTable(table, entry.rowIdx);
    else if (table.isJsonl && entry.record !== undefined) table.jsonlRecords.splice(entry.rowIdx, 0, entry.record);
    else insertRowInTable(table, entry.rowIdx, entry.row);
  } else if (entry.kind === 'addCol') {
    if (dir === 'undo') {
      table.headers.splice(entry.colIdx, 1);
      if (table.isJsonl) {
        for (const rec of table.jsonlRecords) if (rec) delete rec[entry.header];
      } else {
        for (const row of table.rows) row.splice(entry.colIdx, 1);
      }
    } else {
      table.headers.splice(entry.colIdx, 0, entry.header);
      if (!table.isJsonl) {
        for (const row of table.rows) row.splice(entry.colIdx, 0, '');
      }
    }
  }
  return { nextContent: serializeSparseTable(table), structural: true };
}
