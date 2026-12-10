// key=value lines become chips (a value that changed since the previous
// same-shaped line is marked); application log lines split into time, level,
// logger and message, long INFO runs folded.
import type { JenkinsLogRange } from '../../../../../lib/api/types';
import type { BodyRow, Tone } from '../logRows';
import { arr, count, str, type PartRenderer } from './common.ts';

interface FieldRow {
  line: number;
  fields: [string, string][];
  changed: string[];
}

/** One chips row per key=value line; the part's other lines as they are, in order. */
export function fieldRows(rows: FieldRow[], [from, end]: JenkinsLogRange): BodyRow[] {
  const by = new Map(rows.map((r) => [r.line, r]));
  const out: BodyRow[] = [];
  for (let i = from; i < end; i++) {
    const r = by.get(i);
    if (!r) {
      out.push({ r: 'line', line: i });
      continue;
    }
    const changed = new Set(arr<string>(r.changed));
    out.push({ r: 'chips', line: i, chips: arr<unknown[]>(r.fields).map((f) => ({ k: String(f[0] ?? ''), v: String(f[1] ?? ''), changed: changed.has(String(f[0])) })) });
  }
  return out;
}

export const fields: PartRenderer = (p) => fieldRows(arr<FieldRow>(p.data?.rows), p.lines);

export function levelTone(level: string): Tone | undefined {
  const l = level.toUpperCase();
  if (l.startsWith('ERR') || l === 'FATAL' || l === 'SEVERE' || l === 'CRITICAL') return 'danger';
  if (l.startsWith('WARN')) return 'warning';
  if (l === 'DEBUG' || l === 'TRACE') return 'dim';
  return 'info';
}

/** Runs of this many quiet (INFO / DEBUG) lines or more fold into one row. */
export const QUIET_RUN = 20;

interface AppRow {
  line: number;
  time?: string;
  level: string;
  logger?: string;
  message: string;
}

export const appLog: PartRenderer = (p, i) => {
  const rows = arr<AppRow>(p.data?.rows);
  const by = new Map(rows.map((r) => [r.line, r]));
  const cols = 'auto auto auto minmax(0, 1fr)';
  const all: { row: BodyRow; quiet: boolean; level?: string }[] = [];
  for (let l = p.lines[0]; l < p.lines[1]; l++) {
    const r = by.get(l);
    if (!r) {
      all.push({ row: { r: 'line', line: l }, quiet: all.at(-1)?.quiet ?? false, level: all.at(-1)?.level });
      continue;
    }
    const level = str(r.level) ?? '';
    const tone = levelTone(level);
    all.push({
      row: {
        r: 'cells',
        line: l,
        cols,
        tone: tone === 'danger' ? 'danger' : undefined,
        cells: [{ text: str(r.time) ?? '', tone: 'dim', mono: true }, { text: level, tone }, { text: str(r.logger) ?? '', tone: 'dim' }, { text: str(r.message) ?? '' }],
      },
      quiet: tone === 'info' || tone === 'dim',
      level: level.toUpperCase(),
    });
  }
  const out: BodyRow[] = [];
  for (let k = 0; k < all.length; ) {
    let e = k;
    while (e < all.length && all[e].quiet) e++;
    if (e - k >= QUIET_RUN) {
      out.push({ r: 'fold', line: all[k].row.line, id: `p${i}.q${k}`, label: count(e - k, `${all[k].level ?? 'INFO'} line`), rows: all.slice(k, e).map((x) => x.row) });
      k = e;
    } else {
      const stop = Math.max(e, k + 1);
      for (; k < stop; k++) out.push(all[k].row);
    }
  }
  return out;
};
