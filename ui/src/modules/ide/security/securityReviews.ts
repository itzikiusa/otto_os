// The IDE Security page's "Security reviews" line: Security Review flow runs
// whose targets (or source roots) map to the project's roots.
import type { SecurityTarget, ThreadFlowRun } from '../../../lib/api/types';

const under = (path: string, root: string): boolean => {
  const r = root.replace(/\/+$/, '');
  return path === r || path.startsWith(`${r}/`) || r.startsWith(`${path.replace(/\/+$/, '')}/`);
};

/** Newest first. */
export function reviewsForRoots(runs: ThreadFlowRun[], targets: SecurityTarget[], roots: string[]): ThreadFlowRun[] {
  const repoOf = new Map(targets.map((t) => [t.id, t.repo_path]));
  return runs
    .filter((r) => {
      const s = r.config.security;
      if (!s) return false;
      const paths = [...s.targets.map((t) => repoOf.get(t.target_id) ?? ''), ...s.repos].filter(Boolean);
      return paths.some((p) => roots.some((root) => under(p, root)));
    })
    .sort((a, b) => (a.created_at < b.created_at ? 1 : a.created_at > b.created_at ? -1 : 0));
}
