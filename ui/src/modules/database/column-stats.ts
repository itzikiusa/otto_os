import { getNumberFormat } from '../../lib/intlCache.ts';
const COL_INT_FMT = getNumberFormat();
const COL_DEC_FMT = getNumberFormat(undefined, { maximumFractionDigits: 2 });
const NUM_STR_RE = /^-?\d+(?:\.\d+)?$/;

/** Aggregate the current view in batches. Publish only a finished summary.
 *  A filter, tab or column switch cancels pending batches. */
export function columnStats(
  rows: readonly { row: readonly unknown[] }[],
  ci: number,
  publish: (summary: string) => void,
): () => void {
  let sum = 0;
  let numCount = 0;
  let nonNull = 0;
  const distinct = new Set<string>();
  let i = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function step(): void {
    const end = Math.min(rows.length, i + 25_000);
    for (; i < end; i++) {
      const v = rows[i].row[ci];
      if (v === null || v === undefined) continue;
      nonNull++;
      if (distinct.size <= 10_000) distinct.add(typeof v === 'object' ? JSON.stringify(v) : String(v));
      let n = Number.NaN;
      if (typeof v === 'number') n = v;
      else if (typeof v === 'string') {
        const trimmed = v.trim();
        if (trimmed !== '' && NUM_STR_RE.test(trimmed)) n = Number(trimmed);
      }
      if (Number.isFinite(n)) {
        sum += n;
        numCount++;
      }
    }
    if (i < rows.length) {
      timer = setTimeout(step, 0);
      return;
    }
    const fmtNum = (n: number): string =>
      Number.isInteger(n) ? COL_INT_FMT.format(n) : COL_DEC_FMT.format(n);
    const distinctText = distinct.size > 10_000 ? '10k+' : COL_INT_FMT.format(distinct.size);
    const summary =
      numCount > 0 && numCount === nonNull
        ? `sum ${fmtNum(sum)} · avg ${fmtNum(sum / numCount)} · ${distinctText} distinct`
        : `${COL_INT_FMT.format(nonNull)} non-null · ${distinctText} distinct`;
    publish(summary);
  }
  step();
  return () => clearTimeout(timer);
}
