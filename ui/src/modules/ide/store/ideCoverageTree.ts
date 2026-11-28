// The Run panel's coverage tree: a "Run with Coverage" report's files by directory.
import type { IdeCoverageFile } from '../../../lib/api/types';

/** Lines run (covered + partly covered) out of all lines with code, as a 0.1-rounded percent. */
export function coveragePct(covered: number, total: number): number {
  return total === 0 ? 0 : Math.round((covered * 1000) / total) / 10;
}

export interface CoverageTreeFile { path: string; name: string; covered: number; total: number; pct: number }
export interface CoverageTreeDir { dir: string; files: CoverageTreeFile[]; covered: number; total: number; pct: number }

/** The report's files grouped by directory (sorted), with per-file and per-directory totals. */
export function coverageTree(files: readonly IdeCoverageFile[], query = ''): CoverageTreeDir[] {
  const q = query.trim().toLowerCase();
  const dirs = new Map<string, CoverageTreeFile[]>();
  for (const f of files) {
    if (q && !f.path.toLowerCase().includes(q)) continue;
    const cut = f.path.lastIndexOf('/');
    const dir = cut > 0 ? f.path.slice(0, cut) : '.';
    const covered = f.covered.length + f.partial.length;
    const total = covered + f.missed.length;
    const item = { path: f.path, name: f.path.slice(cut + 1), covered, total, pct: coveragePct(covered, total) };
    const list = dirs.get(dir);
    if (list) list.push(item);
    else dirs.set(dir, [item]);
  }
  return [...dirs.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([dir, list]) => {
      const covered = list.reduce((n, f) => n + f.covered, 0);
      const total = list.reduce((n, f) => n + f.total, 0);
      return { dir, files: list.sort((a, b) => a.name.localeCompare(b.name)), covered, total, pct: coveragePct(covered, total) };
    });
}
