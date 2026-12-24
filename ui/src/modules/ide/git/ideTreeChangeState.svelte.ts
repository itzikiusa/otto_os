// The project's changed files as the project tree shows them: one index over every repository of
// the project (local ones from the git store, remote ones from ideRemoteChanges), and the
// background check of the closed folders behind it.

import { api, ApiError } from '../../../lib/api/client';
import type { FsStat } from '../../../lib/api/types/fs';
import { isBroadNonProjectRootClient } from '../../../lib/fileUri';
import { statPath } from '../../../lib/folderCheck';
import { git } from '../../../lib/stores/git.svelte';
import { ide, type IdeFileReadResp } from '../ideStore.svelte';
import { normalizeRootPath } from '../shell/ideProjectHelpers';
import { onIdeTargetReset } from '../store/ideStateSlices.svelte';
import { ideGit } from './ideGitController.svelte';
import { buildIdeTreeGitOverlay, gitTreeKey, type IdeTreeGitOverlay } from './ideGitTreeOverlay';
import { ideRemoteChanges } from './ideRemoteChanges.svelte';
import { RootCheckQueue, submodulePaths, type RootCheckState } from './ideRootCheckQueue';
import { buildTreeChangeIndex, treeChangeSummary, type TreeChangeIndex, type TreeChangeRepo } from './ideTreeChangeMarks';

const local = (): boolean => ide.target.kind === 'local';

/** Folders worth a look inside a project folder that is no repository itself. */
async function childFolders(path: string): Promise<string[]> {
  if (isBroadNonProjectRootClient(path)) return [];
  const root = ide.projectFolders.find((r) => gitTreeKey(r.path) === path);
  if (!root) return [];
  const dir = normalizeRootPath(root.path);
  const listed = () => ide.childrenByDir[dir] ?? (root.isPrimary && ide.treeRootEntries.length ? ide.treeRootEntries : null);
  // Quietly: the folder stays closed, only its listing is read.
  if (!listed()) await ide.relistDir(dir);
  const entries = listed();
  if (!entries) throw new Error('listing unavailable');
  return entries
    .filter((e) => e.kind === 'dir' && !e.ignored && !e.name.startsWith('.') && e.name !== 'node_modules' && e.name !== 'target')
    .map((e) => gitTreeKey(e.path));
}

/** A repository's status leaves out what changed inside its submodules: they are looked into too. */
async function submoduleFolders(path: string): Promise<string[]> {
  // Most repositories have none: asking first keeps a failed read per repository out of the log.
  // No answer (no right to look, or busy) falls through to the read.
  if (local()) {
    const st = await api.bg.get<FsStat>(`${statPath(`${path}/.gitmodules`)}&allow_missing=1`).catch(() => null);
    if (st?.exists === false) return [];
  }
  try {
    const root = ideGit.rootContainingPath(path)?.path || ide.target.root;
    const file = await api.bg.get<IdeFileReadResp>(`/ide/fs/file?${ide.targetQuery({ root, path: `${path}/.gitmodules` })}`);
    return submodulePaths(file.content ?? '').map((p) => `${path}/${p}`);
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) return [];
    throw e;
  }
}

class IdeTreeChangeState {
  /** Folders whose changes are not known yet, and those that could not be read. */
  checks: { pending: number; failed: number } = $state.raw({ pending: 0, failed: 0 });
  /** The check has begun: before that, nothing can be said about the project. */
  started = $state(false);

  readonly repos: TreeChangeRepo[] = $derived.by(() =>
    local()
      ? ideGit.treeGitRepos.map((r) => ({ ...r, truncated: Boolean(git.statusById[r.id]?.untracked_truncated) }))
      : Object.values(ideRemoteChanges.byDir),
  );

  /** Project folders in the order the tree lists them. */
  private readonly roots: string[] = $derived(ide.projectFolders.map((r) => r.path));

  readonly index: TreeChangeIndex = $derived.by(() => buildTreeChangeIndex(this.repos, this.roots));

  readonly overlay: IdeTreeGitOverlay = $derived.by(() =>
    local() ? ideGit.treeGitOverlay : buildIdeTreeGitOverlay(this.repos, this.roots),
  );

  readonly summary = $derived.by(() => treeChangeSummary(this.index, this.checks));

  private readonly queue = new RootCheckQueue(
    {
      items: () => {
        const paths = this.roots.map(gitTreeKey);
        // Repositories known from elsewhere inside the project, still without a status.
        if (local()) for (const r of ideGit.treeGitRepos) if (!r.changes) paths.push(gitTreeKey(r.path));
        return paths;
      },
      state: (path) => (local() ? ideGit.rootState(path) : ideRemoteChanges.state(path)),
      check: async (path): Promise<RootCheckState> => {
        if (!local()) return ideRemoteChanges.read(path);
        const repo = await ideGit.ensureRootDetected(path);
        if (!repo) return ideGit.rootState(path);
        // Shares the read the detection just started.
        if (!git.statusById[repo.id]) await git.refreshStatus(repo.id);
        return git.statusById[repo.id] ? 'checked' : 'unknown';
      },
      children: (path, state) => (state === 'none' ? childFolders(path) : submoduleFolders(path)),
    },
    () => {
      const next = this.queue.summary;
      if (next.pending !== this.checks.pending || next.failed !== this.checks.failed) this.checks = next;
    },
  );

  constructor() {
    onIdeTargetReset(() => this.queue.reset());
  }

  /** The tree is on screen with these project folders in view. */
  look(visibleRoots: readonly string[]): void {
    this.queue.sync(new Set(visibleRoots.map(gitTreeKey)));
    this.started = true;
  }

  rest(): void {
    this.queue.pause();
  }

  retry(): void {
    this.queue.retry();
  }
}

export const ideTreeChangeState = new IdeTreeChangeState();
