// "Update submodules after a branch switch" (G-102): opt-in per repository,
// off by default. After a switch, every initialized submodule whose checkout
// differs from the commit the new branch records is moved to it, one by one;
// git refuses one whose local changes would be overwritten, and the toast
// names it as skipped. Nothing is cloned (uninitialized ones stay as they are).
import { api } from '../../lib/api/client';
import type { SubmoduleInfo } from '../../lib/api/types';
import { plural } from '../../lib/plural';
import { lsGet, lsSet } from '../../lib/storage';
import { toasts } from '../../lib/toast.svelte';

const key = (repoId: string): string => `otto.git.submodulesFollow:${repoId}`;
export const followsSubmodules = (repoId: string): boolean => lsGet(key(repoId)) === '1';
export const setFollowSubmodules = (repoId: string, on: boolean): void => lsSet(key(repoId), on ? '1' : '0');

export async function followSubmodules(repoId: string): Promise<void> {
  if (!followsSubmodules(repoId)) return;
  const encRepo = encodeURIComponent(repoId);
  const list = await api.get<SubmoduleInfo[]>(`/repos/${encRepo}/submodules`).catch(() => [] as SubmoduleInfo[]);
  const moved = list.filter((s) => s.state === 'modified');
  if (moved.length === 0) return;
  const skipped: string[] = [];
  for (const s of moved) await api.post(`/repos/${encRepo}/submodules/update`, { path: s.path }).catch(() => skipped.push(s.path));
  const done = moved.length - skipped.length;
  toasts.info(`${plural(done, 'submodule')} updated`, skipped.length ? `Skipped (local changes or unreachable): ${skipped.join(', ')}` : undefined);
}
