import { api } from '../../lib/api/client';
import type { RepoStatusResp, StashInfo } from '../../lib/api/types';
import { toasts } from '../../lib/toast.svelte';
import { stashTitle } from './gitopsPlan';

/** "Stash dropped" with Undo: the dropped commit is stored back at
 *  stash@{0} under its old message (`op: 'restore'`); `after` gets the status. */
export function toastStashDropped(repoId: string, s: StashInfo, after: (st: RepoStatusResp) => unknown): void {
  const undo = async (): Promise<void> => {
    await after(await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(repoId)}/stash`, { op: 'restore', sha: s.sha, message: s.message }));
  };
  toasts.push('success', 'Stash dropped', stashTitle(s.message), 10_000, { action: { label: 'Undo', run: undo } });
}
