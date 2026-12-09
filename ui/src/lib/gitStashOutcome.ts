import { needResolution } from './api/git';
import type { RepoStatusResp } from './api/types';
import { toasts } from './toast.svelte';

/** A pop / apply that conflicted is a 200 with unmerged paths, and git kept the entry:
 *  warn so it is not dropped as a "leftover" (G-244). True when it conflicted. */
export function warnStashConflicts(op: 'pop' | 'apply', st: RepoStatusResp): boolean {
  const n = st.changes.filter((c) => c.kind === 'conflicted').length;
  if (n) toasts.warn(op === 'pop' ? 'Popped with conflicts' : 'Applied with conflicts', `${needResolution(n)}. The stash entry was kept.`);
  return n > 0;
}
