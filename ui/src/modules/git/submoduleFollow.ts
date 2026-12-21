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
import {
  assessDirtySubmodulesBeforeCheckout,
  type DirtySubmoduleCheckoutAssessment,
  type SubmoduleDirtyState,
} from './gitWorktreeSubmoduleWorktree';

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

interface DaemonSubmoduleCheckoutEntry {
  path: string;
  recorded_sha: string;
  pointer_changed: boolean;
  staged_count: number;
  unstaged_count: number;
  untracked_count: number;
  dirty: boolean;
  status_unavailable?: boolean;
}

interface DaemonSubmoduleCheckoutReport {
  target_ref: string;
  has_dirty_submodules: boolean;
  has_unavailable_submodules?: boolean;
  blocking_paths: string[];
  unavailable_paths?: string[];
  submodules: DaemonSubmoduleCheckoutEntry[];
  guidance: string;
}

/** OT-13.08: Run the nested submodule status check before parent checkout so
 *  dirty nested worktrees (including untracked files even when the gitlink is
 *  unchanged) are surfaced explicitly and unavailable status is kept separate. */
export async function preflightDirtySubmodulesBeforeCheckout(
  repoId: string,
  targetRef: string,
  opts?: { get?: <T>(path: string) => Promise<T>; quiet?: boolean },
): Promise<DirtySubmoduleCheckoutAssessment> {
  const encRepo = encodeURIComponent(repoId);
  const encTarget = encodeURIComponent(targetRef || 'HEAD');
  const get = opts?.get ?? (<T>(path: string) => api.get<T>(path));

  try {
    const report = await get<DaemonSubmoduleCheckoutReport>(
      `/repos/${encRepo}/submodules/checkout-preflight?target=${encTarget}`,
    );
    const states: SubmoduleDirtyState[] = (report.submodules ?? []).map((s) => ({
      path: s.path,
      recordedSha: s.recorded_sha,
      pointerChanged: s.pointer_changed,
      stagedCount: s.staged_count,
      unstagedCount: s.unstaged_count,
      untrackedCount: s.untracked_count,
      statusUnavailable: Boolean(s.status_unavailable),
    }));
    const assessment = assessDirtySubmodulesBeforeCheckout(targetRef, states);
    if (!opts?.quiet && (assessment.hasDirtySubmodules || assessment.hasUnavailableSubmodules)) {
      toasts.warn(assessment.warningTitle, assessment.warningDetail);
    }
    return assessment;
  } catch {
    const fallback = assessDirtySubmodulesBeforeCheckout(targetRef, [
      {
        path: '(submodules)',
        recordedSha: '',
        pointerChanged: false,
        stagedCount: 0,
        unstagedCount: 0,
        untrackedCount: 0,
        statusUnavailable: true,
      },
    ]);
    if (!opts?.quiet) {
      toasts.warn(fallback.warningTitle, fallback.warningDetail);
    }
    return fallback;
  }
}

/** Shared checkout preflight + confirmation gate used by BOTH graph checkout
 *  (`graphActions`) and PR checkout (`pr-checkout-run`) so dirty or unavailable
 *  nested submodules always prompt consistently before switching (OT-13.08). */
export async function confirmDirtySubmodulesBeforeCheckout(
  repoId: string,
  targetRef: string,
  askConfirm: (
    message: string,
    opts: { title: string; confirmLabel: string; danger: boolean },
  ) => Promise<boolean>,
  opts?: { get?: <T>(path: string) => Promise<T> },
): Promise<boolean> {
  const subCheck = await preflightDirtySubmodulesBeforeCheckout(repoId, targetRef, {
    get: opts?.get,
    quiet: true,
  });
  if (!subCheck.hasDirtySubmodules && !subCheck.hasUnavailableSubmodules) {
    return true;
  }
  return askConfirm(subCheck.warningDetail, {
    title: subCheck.warningTitle,
    confirmLabel: 'Switch anyway',
    danger: true,
  });
}
