// JSON (design §4.3): the parsed value pretty-printed, objects and arrays
// foldable, tokens coloured; a value the daemon did not parse stays its lines.
import type { BodyRow } from '../logRows';
import { escapeHtml } from '../../../../../lib/html.ts';
import { lineRows, type PartRenderer } from './common.ts';

/** Open every node of a small document; past this many lines only the top two levels. */
const OPEN_ALL_LINES = 200;

function scalar(v: unknown): string {
  if (typeof v === 'string') return `<span class="tok-str">${escapeHtml(JSON.stringify(v))}</span>`;
  if (typeof v === 'number') return `<span class="tok-num">${v}</span>`;
  if (typeof v === 'boolean' || v === null) return `<span class="tok-kw">${String(v)}</span>`;
  return escapeHtml(JSON.stringify(v) ?? 'null');
}

/** Lines a value takes when fully open (stops counting past the limit). */
function size(v: unknown, limit: number): number {
  if (v === null || typeof v !== 'object') return 1;
  let n = 2;
  for (const c of Object.values(v as object)) {
    n += size(c, limit - n);
    if (n > limit) break;
  }
  return n;
}

/** The pretty rows of `value`; `line` is the part's first log line (every row shows it). */
export function jsonRows(value: unknown, line: number, idBase: string): BodyRow[] {
  const openAll = size(value, OPEN_ALL_LINES + 1) <= OPEN_ALL_LINES;
  let n = 0;
  const walk = (v: unknown, key: string | null, last: boolean, depth: number, path: string): BodyRow[] => {
    const prefix = key === null ? '' : `<span class="tok-key">${escapeHtml(JSON.stringify(key))}</span>: `;
    const comma = last ? '' : ',';
    if (v === null || typeof v !== 'object' || Object.keys(v).length === 0) {
      const t = v !== null && typeof v === 'object' ? (Array.isArray(v) ? '[]' : '{}') : scalar(v);
      return [{ r: 'text', line, indent: depth, n: ++n, text: '', html: prefix + t + comma }];
    }
    const isArr = Array.isArray(v);
    const entries = Object.entries(v as object);
    const head = ++n;
    const inner = entries.flatMap(([k, c], idx) => walk(c, isArr ? null : k, idx === entries.length - 1, depth + 1, `${path}.${idx}`));
    const close: BodyRow = { r: 'text', line, indent: depth, n: ++n, text: '', html: (isArr ? ']' : '}') + comma };
    return [
      {
        r: 'fold',
        line,
        id: `${idBase}${path}`,
        label: prefix + (isArr ? '[' : '{'),
        summary: `… ${entries.length} ${isArr ? 'items' : 'keys'} ${isArr ? ']' : '}'}${comma}`,
        open: openAll || depth < 2,
        rows: [...inner, close],
        html: true,
        n: head,
        indent: depth,
      },
    ];
  };
  return walk(value, null, true, 0, '');
}

export const json: PartRenderer = (p, i) => (p.data && 'value' in p.data ? jsonRows(p.data.value, p.lines[0], `p${i}.j`) : lineRows(p.lines, 'json'));
