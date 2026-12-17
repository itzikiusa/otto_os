// Test results (go test, Maven Surefire, Gradle, JUnit, Karma, Jest/Vitest,
// Playwright) as one table, failures first and open, the passing rows folded;
// frontend builds as their chunk table and diagnostics with file:line.
import type { BodyRow, Cell } from '../logRows';
import { arr, BLOCK_INT_FMT, count, num, outputFold, secs, str, type PartRenderer } from './common.ts';

interface TestRow {
  name: string;
  result: 'pass' | 'fail' | 'skip';
  seconds?: number;
  coverage?: string;
  line: number;
}

function coverageCell(c: string | undefined): Cell {
  const v = c ? parseFloat(c) : NaN;
  return Number.isFinite(v) ? { text: c!, bar: Math.min(100, v) / 100, mono: true } : { text: c ?? '', tone: 'dim' };
}

export const tests: PartRenderer = (p, i) => {
  const d = p.data ?? {};
  const rows = arr<TestRow>(d.rows);
  const withCov = rows.some((r) => r.coverage);
  const cols = withCov ? 'minmax(0, 1fr) 8ch 9ch 16ch' : 'minmax(0, 1fr) 8ch 9ch';
  const row = (r: TestRow): BodyRow => ({
    r: 'cells',
    line: num(r.line) ?? p.lines[0],
    cols,
    tone: r.result === 'fail' ? 'danger' : undefined,
    cells: [
      { text: str(r.name) ?? '', mono: true },
      { text: r.result === 'fail' ? 'failed' : r.result === 'skip' ? 'skipped' : 'ok', tone: r.result === 'fail' ? 'danger' : r.result === 'skip' ? 'dim' : 'success' },
      { text: secs(num(r.seconds)), mono: true },
      ...(withCov ? [coverageCell(str(r.coverage))] : []),
    ],
  });
  const failed = rows.filter((r) => r.result === 'fail');
  const rest = rows.filter((r) => r.result !== 'fail');
  const passed = num(d.passed) ?? rest.filter((r) => r.result === 'pass').length;
  const skipped = num(d.skipped) ?? rest.filter((r) => r.result === 'skip').length;
  const out: BodyRow[] = [];
  if (rows.length) {
    out.push({ r: 'cells', line: p.lines[0], cols, head: true, cells: [{ text: 'Test' }, { text: 'Result' }, { text: 'Time' }, ...(withCov ? [{ text: 'Coverage' }] : [])] });
    out.push(...failed.map(row));
    if (rest.length) {
      const label = [passed ? `${BLOCK_INT_FMT.format(passed)} passed` : '', skipped ? `${BLOCK_INT_FMT.format(skipped)} skipped` : ''].filter(Boolean).join(' · ') || count(rest.length, 'row');
      // With no failure the table is the point: open.
      out.push({ r: 'fold', line: p.lines[0], id: `p${i}.ok`, label, open: failed.length === 0 && rest.length <= 50, rows: rest.map(row) });
    }
  }
  return [...out, ...outputFold(p.lines, `p${i}.out`)];
};

export const frontend: PartRenderer = (p, i) => {
  const chunks = arr<{ name: string; size: string; raw?: string }>(p.data?.chunks);
  const diags = arr<{ level: 'error' | 'warning'; file?: string; line?: number; message: string; at: number }>(p.data?.diagnostics);
  const cols = 'minmax(0, 1fr) 12ch 12ch';
  const out: BodyRow[] = [];
  if (chunks.length) {
    out.push({ r: 'cells', line: p.lines[0], cols, head: true, cells: [{ text: 'Chunk' }, { text: 'Size' }, { text: 'Raw size' }] });
    for (const c of chunks) out.push({ r: 'cells', line: p.lines[0], cols, cells: [{ text: str(c.name) ?? '', mono: true }, { text: str(c.size) ?? '', mono: true }, { text: str(c.raw) ?? '', mono: true, tone: 'dim' }] });
  }
  for (const d of diags) {
    const where = str(d.file) ? `${d.file}${num(d.line) !== undefined ? `:${d.line}` : ''}` : '';
    out.push({ r: 'title', line: num(d.at) ?? p.lines[0], tag: d.level === 'error' ? 'ERROR' : 'WARN', tone: d.level === 'error' ? 'danger' : 'warning', text: [where, str(d.message)].filter(Boolean).join(' — ') });
  }
  return [...out, ...outputFold(p.lines, `p${i}.out`)];
};
