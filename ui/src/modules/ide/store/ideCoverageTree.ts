import { getCollator } from '../../../lib/intlCache.ts';
// The Run panel's coverage tree: a "Run with Coverage" report's files by directory.
import type { IdeCoverageFile } from '../../../lib/api/types';

/** Lines run (covered + partly covered) out of all lines with code, as a 0.1-rounded percent. */
export function coveragePct(covered: number, total: number): number {
  return total === 0 ? 0 : Math.round((covered * 1000) / total) / 10;
}

export interface CoverageTreeFile { path: string; name: string; covered: number; total: number; pct: number }
export interface CoverageTreeDir { dir: string; files: CoverageTreeFile[]; covered: number; total: number; pct: number }

const COVERAGE_COLLATOR = getCollator();

/** The report's files grouped by directory (sorted), with per-file and per-directory totals. */
export function coverageTree(files: readonly IdeCoverageFile[], query = ''): CoverageTreeDir[] {
  const q = query.trim().toLowerCase();
  const dirs = new Map<string, { files: CoverageTreeFile[]; covered: number; total: number }>();
  for (let i = 0; i < files.length; i++) {
    const f = files[i];
    if (q && !f.path.toLowerCase().includes(q)) continue;
    const cut = f.path.lastIndexOf('/');
    const dir = cut > 0 ? f.path.slice(0, cut) : '.';
    const covered = f.covered.length + f.partial.length;
    const total = covered + f.missed.length;
    const item: CoverageTreeFile = { path: f.path, name: f.path.slice(cut + 1), covered, total, pct: coveragePct(covered, total) };
    let entry = dirs.get(dir);
    if (!entry) {
      entry = { files: [item], covered, total };
      dirs.set(dir, entry);
    } else {
      entry.files.push(item);
      entry.covered += covered;
      entry.total += total;
    }
  }
  const out: CoverageTreeDir[] = [];
  for (const [dir, entry] of dirs) {
    entry.files.sort((a, b) => COVERAGE_COLLATOR.compare(a.name, b.name));
    out.push({ dir, files: entry.files, covered: entry.covered, total: entry.total, pct: coveragePct(entry.covered, entry.total) });
  }
  out.sort((a, b) => COVERAGE_COLLATOR.compare(a.dir, b.dir));
  return out;
}
