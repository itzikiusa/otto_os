// Otto's own work folders: a flow run's agents and a scheduled task's work in
// Git worktrees under Otto's data folder, which are deleted when the work
// ends. They belong to a repository; they are never one a person works in, so
// nothing registers them, starts a thread in them or offers them as a choice.

/** `<data>/otto-runs/thread-flow-worktrees/<run>/<task>` and `<data>/scheduled/<task>/worktrees/<run>`. */
const RUN = /\/otto-runs\/thread-flow-worktrees\/([^/]+)(?:\/|$)/;
const TASK = /\/scheduled\/[^/]+\/worktrees\/[^/]+/;

/** Whether `path` lies in a folder Otto made for its agents. */
export const isOttoWorktree = (path: string | null | undefined): boolean => !!path && (RUN.test(path) || TASK.test(path));

/** The flow run whose work folder holds `path` (its `cwd` names the repository), or null. */
export const flowRunOfPath = (path: string | null | undefined): string | null => RUN.exec(path ?? '')?.[1] ?? null;
