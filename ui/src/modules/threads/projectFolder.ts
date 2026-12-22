// The folder a new thread may start in, given the folder of an existing one. A
// run's agent works in a folder Otto made for it and deletes with the run, so
// the thread starts in the repository that run belongs to instead.
import { getFlowRun } from '../../lib/api/thread-flows';
import { flowRunOfPath, isOttoWorktree } from '../../lib/flowWorktree';

/** Whether a new thread can't start in `path` itself: resolve it first. */
export const needsProject = (path: string | null | undefined): path is string => isOttoWorktree(path);

/** `path` itself, the repository behind an Otto folder, or null when that
 *  repository is not known any more (the stage then picks its folder as for
 *  any new thread). */
export async function projectFolder(path: string): Promise<string | null> {
  if (!isOttoWorktree(path)) return path;
  const run = flowRunOfPath(path);
  const cwd = run ? await getFlowRun(run).then((s) => s.run.cwd, () => null) : null;
  return cwd && !isOttoWorktree(cwd) ? cwd : null;
}
