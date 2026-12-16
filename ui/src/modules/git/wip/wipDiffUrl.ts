import { api } from '../../../lib/api/client';
import type { DiffResp, RepoStatusResp } from '../../../lib/api/types';
import { localWs, pick, type DiffFileLoader } from '../../../lib/diff/diff-load';

/** Per-file WIP diff URL. A staged rename sends its origin too, or the new
 *  name alone reads as a whole-file add (+N −0). */
export function wipDiffUrl(repoId: string, target: string, path: string, changes: RepoStatusResp['changes']): string {
  const orig = target === 'staged' ? changes.find((c) => c.path === path)?.orig_path : null;
  const old = orig ? `&old_path=${encodeURIComponent(orig)}` : '';
  const ws = localWs.get() ? '&ignore_whitespace=true' : '';
  return `/repos/${repoId}/diff?target=${target}&path=${encodeURIComponent(path)}${old}${ws}`;
}

/** Keep "Load anyway" on the same side and whitespace setting as the preview. */
export function wipFileLoader(repoId: string, target: string, changes: RepoStatusResp['changes']): DiffFileLoader {
  return async (file, { full, signal }) => {
    const url = wipDiffUrl(repoId, target, file.path, changes);
    const resp = await api.get<DiffResp>(full ? url + '&full=true' : url, signal);
    // pick combines type-change pairs. On an untracked replacement the
    // deletion belongs to the separate staged row, never to this patch.
    if (target === 'working' && changes.some(c => c.path === file.path && c.kind === 'untracked')) {
      return resp.files.find(f => f.path === file.path && f.status !== 'deleted') ?? null;
    }
    return pick(resp, file);
  };
}
