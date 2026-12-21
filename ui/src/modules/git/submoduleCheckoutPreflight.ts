// Pure, shared nested-submodule checkout preflight (OT-13.08).
// Kept free of top-level Svelte/DOM imports so both production checkout flows
// (graphActions, pr-checkout-run) and `node --test` exercise the exact same code.

import {
  assessDirtySubmodulesBeforeCheckout,
  type DirtySubmoduleCheckoutAssessment,
  type SubmoduleDirtyState,
} from './gitWorktreeSubmoduleWorktree.ts';

export interface DaemonSubmoduleCheckoutEntry {
  path: string;
  recorded_sha: string;
  pointer_changed: boolean;
  staged_count: number;
  unstaged_count: number;
  untracked_count: number;
  dirty: boolean;
  status_unavailable?: boolean;
}

export interface DaemonSubmoduleCheckoutReport {
  target_ref: string;
  has_dirty_submodules: boolean;
  has_unavailable_submodules?: boolean;
  blocking_paths: string[];
  unavailable_paths?: string[];
  submodules: DaemonSubmoduleCheckoutEntry[];
  guidance: string;
}

export interface SubmoduleCheckoutConfirmOpts {
  title: string;
  confirmLabel: string;
  danger: boolean;
}

/** Run `/repos/{id}/submodules/checkout-preflight?target=...` and evaluate
 *  nested dirty or unavailable submodule state (including untracked files when
 *  the recorded gitlink is unchanged). */
export async function runSubmoduleCheckoutPreflight(
  repoId: string,
  targetRef: string,
  get: <T>(path: string) => Promise<T>,
): Promise<DirtySubmoduleCheckoutAssessment> {
  const encRepo = encodeURIComponent(repoId);
  const encTarget = encodeURIComponent(targetRef || 'HEAD');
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
    return assessDirtySubmodulesBeforeCheckout(targetRef, states);
  } catch {
    return assessDirtySubmodulesBeforeCheckout(targetRef, [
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
  }
}

/** Shared preflight gate used by ALL parent-repo checkout entry points (graph
 *  checkout, remote checkout, and PR "Check out"). Prompts when any submodule
 *  has dirty nested work (staged/unstaged/untracked) or unavailable status.
 *  Returns `{ proceed: false }` when the user declines to switch. */
export async function confirmSubmoduleCheckoutPreflight(
  repoId: string,
  targetRef: string,
  deps: {
    get: <T>(path: string) => Promise<T>;
    confirm: (message: string, opts: SubmoduleCheckoutConfirmOpts) => Promise<boolean>;
  },
): Promise<{ proceed: boolean; assessment: DirtySubmoduleCheckoutAssessment }> {
  const assessment = await runSubmoduleCheckoutPreflight(repoId, targetRef, deps.get);
  if (!assessment.hasDirtySubmodules && !assessment.hasUnavailableSubmodules) {
    return { proceed: true, assessment };
  }
  const proceed = await deps.confirm(assessment.warningDetail, {
    title: assessment.warningTitle,
    confirmLabel: 'Switch anyway',
    danger: true,
  });
  return { proceed, assessment };
}
