import type { FileChange } from '../../../lib/api/types';
import { gitTreeKey, treeRepoPrefixes } from './ideGitTreeOverlay';

interface TreeRepo {
  id: string;
  path: string;
  aliases: readonly string[];
  changes: readonly FileChange[] | null;
}

export interface TreeChange {
  repoId: string;
  relative: string;
  absolute: string;
  change: FileChange;
}

const prefix = (dir: string) => dir === '/' ? '/' : dir + '/';

/** Use the same aliases as the dots. Keep the spelling of the tree for opening the file
 *  and the original repository-relative path for Git actions. Only evaluated on demand. */
export function changesInFolder(folder: string, repos: readonly TreeRepo[]) {
  const scope = prefix(gitTreeKey(folder));
  const base = prefix(folder.replace(/\/+$/, '') || '/');
  const rows: TreeChange[] = [];
  const repoIds: string[] = [];
  for (const repo of repos) {
    const roots = treeRepoPrefixes(repo).map(prefix).filter((p) => scope.startsWith(p) || p.startsWith(scope));
    if (!roots.length) continue;
    repoIds.push(repo.id);
    for (const change of repo.changes ?? []) {
      if (change.path.split('/').some((part) => !part || part === '..' || part === '.')) continue;
      for (const root of roots) {
        const path = root + change.path;
        if (!path.startsWith(scope)) continue;
        const relative = path.slice(scope.length);
        rows.push({ repoId: repo.id, relative, absolute: base + relative, change });
      }
    }
  }
  return { rows, repoIds };
}

export function needsGitView(change: FileChange): boolean {
  // A staged edit or rename may also have an unstaged deletion.
  return change.kind === 'deleted' || change.xy?.[1] === 'D';
}
