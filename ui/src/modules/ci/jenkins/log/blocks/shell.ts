// Shell output (the most frequent block): each `+ command` of the step is a
// sub-header; a column layout the daemon recognised becomes a real table.
import type { BodyRow, Cell } from '../logRows';
import { count, foldTail, lineRows, str, arr, type PartRenderer } from './common.ts';

export const command: PartRenderer = (p) => [{ r: 'title', line: p.lines[0], tag: '+', text: str(p.data?.command) ?? '' }, ...lineRows([p.lines[0] + 1, p.lines[1]])];

/** CSS grid columns sized to the widest cell (capped), the last one taking the rest. */
export function gridCols(rows: string[][]): string {
  const n = Math.max(0, ...rows.map((r) => r.length));
  const w: number[] = [];
  for (let c = 0; c < n; c++) w.push(Math.min(48, Math.max(3, ...rows.map((r) => (r[c] ?? '').length))));
  return w.map((x, c) => (c === n - 1 ? 'minmax(0, 1fr)' : `${x + 2}ch`)).join(' ');
}

const PERCENT = /^(\d{1,3})%$/;

export const table: PartRenderer = (p, i) => {
  const header = arr<string>(p.data?.header).map(String);
  const rows = arr<unknown[]>(p.data?.rows).map((r) => arr<unknown>(r).map((c) => String(c ?? '')));
  if (!header.length && !rows.length) return lineRows(p.lines);
  const cols = gridCols([header, ...rows]);
  const cell = (t: string): Cell => {
    const m = PERCENT.exec(t);
    return m ? { text: t, bar: Math.min(100, Number(m[1])) / 100, tone: Number(m[1]) >= 90 ? 'danger' : undefined } : { text: t };
  };
  const body: BodyRow[] = rows.map((r) => ({ r: 'cells', line: p.lines[0], cols, cells: r.map(cell) }));
  return [
    ...(header.length ? [{ r: 'cells', line: p.lines[0], cols, head: true, cells: header.map((h) => ({ text: h })) } as BodyRow] : []),
    ...foldTail(body, 10, `p${i}.rows`, (n) => count(n, 'more row')),
  ];
};
