import type { Workspace } from '../lib/api/types';

type WorkspaceRow = Pick<Workspace, 'id' | 'name' | 'root_path'>;

function grouped(rows: readonly WorkspaceRow[], key: (row: WorkspaceRow) => string) {
  const result = new Map<string, WorkspaceRow[]>();
  for (const row of rows) {
    const k = key(row);
    const group = result.get(k);
    if (group) group.push(row);
    else result.set(k, [row]);
  }
  return result;
}

// Only repeated names need a folder. Count distinct roots first so two
// workspaces at one path never make unrelated labels show the entire path.
export function workspaceFolders(rows: readonly WorkspaceRow[]): Map<string, string> {
  const result = new Map<string, string>();
  for (const group of grouped(rows, row => row.name.trim().toLowerCase()).values()) {
    if (group.length < 2) continue;
    const roots = grouped(group, row => row.root_path.split(/[\\/]/).filter(Boolean).join('/') || '/');
    const counts = new Map<string, number>();
    const suffixes = (path: string) => {
      const parts = path.split('/');
      return parts.map((_, i) => parts.slice(-i - 1).join('/') || '/');
    };
    for (const path of roots.keys()) {
      for (const tail of suffixes(path)) counts.set(tail, (counts.get(tail) ?? 0) + 1);
    }
    for (const [path, items] of roots) {
      const base = suffixes(path).find(tail => counts.get(tail) === 1) ?? path;
      // ULIDs created together share a timestamp prefix. Extend the
      // trailing identifier only if the short form also collides.
      const ids = [...new Set(items.map(row => row.id))];
      let length = 6;
      while (new Set(ids.map(id => id.slice(-length))).size < ids.length) length++;
      for (const id of ids) result.set(id, ids.length > 1 ? base + ' · ' + id.slice(-length) : base);
    }
  }
  return result;
}

/** Keep registered names unless two visible folders share one. The same
 * shortest distinct suffix used by the workspace switcher identifies them
 * in project headings, their action labels and the project filter. */
export function labelProjectFolders<T extends { cwd: string; label: string }>(rows: T[]): T[] {
  const suffixes = workspaceFolders(rows.map(({ cwd, label }) => ({ id: cwd, name: label, root_path: cwd })));
  if (!suffixes.size) return rows;
  return rows.map((row) => {
    const suffix = suffixes.get(row.cwd);
    if (!suffix) return row;
    const label = row.cwd.split(/[\\/]/).filter(Boolean).at(-1) === row.label ? suffix : row.label + ' · ' + suffix;
    return { ...row, label };
  });
}
