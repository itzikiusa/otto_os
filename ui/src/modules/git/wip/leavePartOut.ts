// "Leave this part out" while every change only counts as included (nothing is
// staged yet): the index gets them all, exactly as the commit would write it,
// then loses this one part. If that second step fails, the index goes back to
// what it was before the click: nothing staged. Never more staged than the
// person chose. unit-tested in unit/gitHunkLabel.test.ts.
import { api } from '../../../lib/api/client';
import { loadErrorText } from '../../../lib/loadError';
import { git } from '../../../lib/stores/git.svelte';
import type { DiffResp, Hunk, RepoStatusResp, StageHunkReq, StageHunkResp } from '../../../lib/api/types';
import { wipDiffUrl } from './wipDiffUrl';

/** The same lines the person was reading, whatever side they came from. */
export const sameHunk = (a: Hunk | undefined, b: Hunk): boolean =>
  !!a && a.lines.length === b.lines.length &&
  a.lines.every((l, i) => l.origin === b.lines[i].origin && l.content === b.lines[i].content);

/** Undo the first step. Nothing was staged before it, so unstaging what it
 *  staged IS the state before the click; the files on disk are not touched.
 *  `added` false: the write itself failed, so ask git which of the files it
 *  did stage (naming a new file git doesn't know would be refused). */
async function unstageAgain(repoId: string, paths: string[], added: boolean): Promise<void> {
  const url = `/repos/${encodeURIComponent(repoId)}`;
  let undo = paths;
  if (!added) {
    const now = await api.get<RepoStatusResp>(`${url}/status?fresh=true`, undefined, { noDedupe: true });
    const staged = new Set(now.changes.filter((c) => c.staged).map((c) => c.path));
    undo = paths.filter((p) => staged.has(p));
  }
  if (undo.length > 0) await api.post<RepoStatusResp>(`${url}/unstage`, { paths: undo });
}

export async function leavePartOut(
  repoId: string, paths: string[], changes: RepoStatusResp['changes'], req: StageHunkReq, shown: Hunk,
): Promise<StageHunkResp> {
  let added = false;
  try {
    await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(repoId)}/stage`, { paths });
    added = true;
    const staged = await api.get<DiffResp>(wipDiffUrl(repoId, 'staged', req.path, changes), undefined, { noDedupe: true });
    const file = staged.files.find((f) => f.path === req.path);
    const hunk = file?.hunks[req.hunk_index];
    if (!file?.fingerprint || !sameHunk(hunk, shown)) {
      throw new Error('The file changed since this diff was shown. Nothing was left out; try again on the new diff.');
    }
    return await api.post<StageHunkResp>(`/repos/${encodeURIComponent(repoId)}/stage-hunk`, {
      ...req, hunk_header: hunk!.header, fingerprint: file.fingerprint, op: 'unstage',
    });
  } catch (e) {
    let left: unknown = null;
    try {
      await unstageAgain(repoId, paths, added);
    } catch (again) {
      left = again ?? true;
    }
    void git.refreshStatus(repoId, { force: true });
    if (left === null) throw e;
    throw new Error(`The files couldn’t be put back, so they may all be staged now. Check what is included before you commit. (${loadErrorText(e)})`, { cause: e });
  }
}
