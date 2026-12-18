import { getNumberFormat } from '../../../../../lib/intlCache.ts';
// Shared pieces of the block renderers (design §4.3): every renderer turns one
// typed part of a block's body into rows; whatever it does not format stays
// the part's own lines.
import type { JenkinsLogBlock, JenkinsLogPart, JenkinsLogRange } from '../../../../../lib/api/types';
import type { BodyRow, Tone } from '../logRows';

export type PartRenderer = (part: JenkinsLogPart, index: number, block: JenkinsLogBlock) => BodyRow[];

/** The lines of a range as they are (`lang` highlights them, `numbered` adds a gutter). */
export function lineRows([from, end]: JenkinsLogRange, lang?: string, numbered = false): BodyRow[] {
  const out: BodyRow[] = [];
  for (let i = from; i < end; i++) out.push(lang || numbered ? { r: 'line', line: i, lang, n: numbered ? i - from + 1 : undefined } : { r: 'line', line: i });
  return out;
}

export const plainPart: PartRenderer = (p) => lineRows(p.lines);

export const BLOCK_INT_FMT = getNumberFormat();
export const count = (n: number, one: string, many = `${one}s`): string => `${BLOCK_INT_FMT.format(n)} ${n === 1 ? one : many}`;

/** Keep the first `keep` rows; the rest go into one closed fold ("12 more lines"). */
export function foldTail(rows: BodyRow[], keep: number, id: string, label: (n: number) => string): BodyRow[] {
  if (rows.length <= keep + 1) return rows;
  const rest = rows.slice(keep);
  return [...rows.slice(0, keep), { r: 'fold', line: rest[0].line, id, label: label(rest.length), rows: rest }];
}

/** A part's raw lines behind one closed fold ("Output · 214 lines"). */
export function outputFold(range: JenkinsLogRange, id: string, what = 'Output'): BodyRow[] {
  const n = range[1] - range[0];
  return n > 0 ? [{ r: 'fold', line: range[0], id, label: `${what} · ${count(n, 'line')}`, rows: lineRows(range) }] : [];
}

export function httpTone(status: number | undefined): Tone | undefined {
  if (status === undefined) return undefined;
  return status >= 500 ? 'danger' : status >= 400 ? 'warning' : status >= 200 && status < 400 ? 'success' : undefined;
}

export function secs(s: number | undefined): string {
  if (s === undefined || !Number.isFinite(s)) return '';
  if (s < 60) return `${s < 10 ? s.toFixed(1) : Math.round(s)} s`;
  const m = Math.floor(s / 60);
  return `${m} min ${Math.round(s - m * 60)} s`;
}

export const str = (v: unknown): string | undefined => (typeof v === 'string' ? v : typeof v === 'number' ? String(v) : undefined);
export const num = (v: unknown): number | undefined => (typeof v === 'number' && Number.isFinite(v) ? v : undefined);
export const arr = <T>(v: unknown): T[] => (Array.isArray(v) ? (v as T[]) : []);
export const isRange = (v: unknown): v is JenkinsLogRange => Array.isArray(v) && v.length === 2 && v.every((x) => Number.isInteger(x));

/** Highlighter language for a file part's `language`. */
export function langFor(language: string | undefined): string | undefined {
  switch (language) {
    case 'env':
    case 'shell':
      return 'bash';
    case undefined:
      return undefined;
    default:
      return language;
  }
}
