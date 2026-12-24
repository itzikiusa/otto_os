import type { RepoStatusResp } from '../../lib/api/types';

// What the header's one sync button does next. The branch's own state decides:
// an unpublished branch is published, incoming commits come before outgoing
// ones (a push would be refused while the upstream is ahead), and a branch in
// step with its upstream looks for news.

export type SyncVerb = 'fetch' | 'pull' | 'push';

export interface SyncStep {
  verb: SyncVerb;
  label: string;
  /** Commits the step moves; 0 draws no number. */
  count: number;
}

type SyncStatus = Pick<RepoStatusResp, 'branch' | 'upstream' | 'ahead' | 'behind'>;

/** `git status` names a detached HEAD "(detached)": no branch to pull or push. */
export function syncStep(status: SyncStatus, noRemote: boolean): SyncStep {
  if (!noRemote && status.branch !== '(detached)') {
    if (status.upstream == null) return { verb: 'push', label: 'Publish', count: 0 };
    if (status.behind > 0) return { verb: 'pull', label: 'Pull', count: status.behind };
    if (status.ahead > 0) return { verb: 'push', label: 'Push', count: status.ahead };
  }
  return { verb: 'fetch', label: 'Fetch', count: 0 };
}

/** The verb that is running right now, whichever control started it. */
export function runningStep(verb: SyncVerb, upstream: string | null | undefined): SyncStep {
  const label = verb === 'fetch' ? 'Fetching…' : verb === 'pull' ? 'Pulling…' : upstream ? 'Pushing…' : 'Publishing…';
  return { verb, label, count: 0 };
}
