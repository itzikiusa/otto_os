// The git graph's mutating actions (arch-1-09: split out of GraphView.svelte):
// checkout (with the stash → switch → restore path), branch create / rename /
// delete, tags, stashes, worktrees, submodules, pull, rebase, cherry-pick,
// revert and GitFlow starts — each over `gitApi` / the git store, with its
// confirmation and its toasts. GraphView owns the graph state and passes it
// in as a host (getters for state, its refresh helpers as functions); the
// menus (graphMenus.ts) and the refs sidebar call these.

import { api, ApiError, isDirtyGitRefusal } from '../../../lib/api/client';
import { worktreeName, worktreeRemovePlan } from '../gitopsPlan';
import { rebasePublishedNote } from '../operationState';
import type { CommitInfo, MergePreview, RebasePreview, RefBranch, Repo, RepoStatusResp, ResetResp, StashInfo, SubmoduleInfo, WorktreeInfo } from '../../../lib/api/types';
import { toasts } from '../../../lib/toast.svelte';
import { confirmer } from '../../../lib/confirm.svelte';
import { confirmOutward } from '../../../lib/confirmOutward';
import { toastError } from '../../../lib/toastError';
import { plural } from '../../../lib/plural';
import { copyTextOrThrow } from '../../../lib/clipboard';
import { git } from '../../../lib/stores/git.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { runPull } from '../pullFlow';
import { confirmDirtySubmodulesBeforeCheckout, followSubmodules } from '../submoduleFollow';
import { toastStashDropped } from '../stashUndo';
import { refNameProblem } from '../../../lib/gitRefName';

/** What the refs tree knows about branch names (GraphView's `refKnowledge`). */
export interface RefKnowledge {
  remoteNames: Set<string>;
  localNames: Set<string>;
  currentBranch: string | null;
}

/** GraphView's side of the actions: live state (getters; the busy flags and
 *  the side lists are written back) and the refresh helpers it owns. */
export interface GraphActionsHost {
  readonly repoId: string;
  readonly workspaceId: string;
  readonly onstatus: (s: RepoStatusResp) => void;
  checkoutBusy: string;
  openWtBusy: string;
  worktrees: WorktreeInfo[];
  submodules: SubmoduleInfo[];
  readonly currentRepoPath: string;
  readonly refKnowledge: RefKnowledge;
  normPath(p: string): string;
  adoptRefsRev(): void;
  refreshAfter(status?: RepoStatusResp): Promise<void>;
  refreshAfterCheckout(status: RepoStatusResp, stashed: boolean): Promise<void>;
  mutate(path: string, body: unknown, okTitle: string, okDetail?: string): Promise<boolean>;
  holdDiff(): void;
  stashShortMsg(s: StashInfo): string;
  onresolveconflicts?: () => void;
}

export type GraphActions = ReturnType<typeof createGraphActions>;

export function createGraphActions(h: GraphActionsHost) {
  const { normPath, adoptRefsRev, refreshAfter, refreshAfterCheckout, mutate, holdDiff, stashShortMsg } = h;

  /** Copy `text` to the clipboard and toast success/failure with `label`. */
  async function clip(text: string, label: string): Promise<void> {
    try {
      await copyTextOrThrow(text);
      toasts.success('Copied', label);
    } catch {
      toasts.error('Couldn’t copy to the clipboard', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  // ── GitFlow: start a feature/release/hotfix branch off a commit or branch tip.
  //    Reuses the same /branch endpoint (checkout:true) as the plain create. ──
  /** Normalize a user-typed flow name: trim, drop a leading flow prefix if they
   *  typed it, and collapse internal whitespace to dashes. '' → skip. */
  function normalizeFlowName(raw: string): string {
    return raw
      .trim()
      .replace(/^(feature|release|hotfix)\//i, '')
      .replace(/\s+/g, '-');
  }

  // Right-clicking a ref doesn't check it out. Make the actual base visible
  // before a checkout that could replace most of the current working tree.
  function branchPrompt(label: string, from: string): string {
    const current = h.refKnowledge.currentBranch;
    const base = current && current !== from ? `Start from “${from}” (currently on “${current}”).` : `Start from “${from}”.`;
    return `${base} Otto will switch to the new branch.\n\n${label}`;
  }

  async function startFlowBranch(
    flow: 'feature' | 'release' | 'hotfix',
    startPoint: string,
  ): Promise<void> {
    const label = flow[0].toUpperCase() + flow.slice(1);
    const full = (raw: string): string => `${flow}/${normalizeFlowName(raw)}`;
    // G-192: checked before the request; a refused name re-opens with what was typed.
    await promptUntilDone(
      branchPrompt(`New ${flow} branch name`, startPoint),
      { title: `Start ${flow}`, confirmLabel: 'Start', placeholder: 'short-name', validate: (v) => refNameProblem(full(v), h.refKnowledge.localNames) },
      (raw) => mutate('/branch', { name: full(raw), start_point: startPoint, checkout: true }, `${label} branch created`, full(raw)),
    );
  }

  /** G-164: look before the leap — a pick predicted to conflict asks first
   *  (a clean one, or one the prediction can't judge, runs as before). */
  async function cherryPick(c: CommitInfo, head?: string | null): Promise<void> {
    const targetRepo = h.repoId;
    const p = await api
      .post<MergePreview>(`/repos/${encodeURIComponent(targetRepo)}/merge/preview`, { source: c.sha, target: 'HEAD', base: `${c.sha}^` })
      .catch(() => null);
    if (h.repoId !== targetRepo) return;
    if (p?.conflicts) {
      const files = p.conflicted_files;
      const list = files.slice(0, 5).join(', ') + (files.length > 5 ? ', …' : '');
      const ok = await confirmer.ask(
        `Cherry-picking ${c.short_sha} will conflict in ${plural(files.length, 'file')}: ${list}. You can resolve or abort it afterwards.`,
        { title: 'Cherry-pick will conflict', confirmLabel: 'Cherry-pick anyway' },
      );
      if (!ok || h.repoId !== targetRepo) return;
    }
    // A merge commit's changes are taken against its first parent (G-171).
    const mainline = c.parents.length > 1 ? 1 : undefined;
    await mutate('/cherry-pick', { sha: c.sha, expected_head: head ?? undefined, mainline }, 'Cherry-picked', c.short_sha);
  }

  async function revertCommit(c: CommitInfo, head?: string | null): Promise<void> {
    const targetRepo = h.repoId;
    const merge = c.parents.length > 1; // reverted against its first parent (G-171)
    const ok = await confirmer.ask(
      `Revert commit ${c.short_sha} — “${c.subject}”? This creates a new commit undoing its changes${merge ? ' (what the merge brought into its first parent)' : ''}.`,
      { title: 'Revert commit', confirmLabel: 'Revert', danger: false },
    );
    if (!ok || h.repoId !== targetRepo) return;
    await mutate('/revert', { sha: c.sha, expected_head: head ?? undefined, mainline: merge ? 1 : undefined }, 'Reverted', c.short_sha);
  }

  /** Ask for a name and run `submit`; a refusal (bad or taken name) re-opens
   *  the dialog with what was typed instead of losing it. */
  async function promptUntilDone(
    message: string,
    opts: { title: string; confirmLabel: string; placeholder?: string; initial?: string; validate?: (v: string) => string | null },
    submit: (value: string) => Promise<boolean>,
  ): Promise<void> {
    let initial = opts.initial;
    for (;;) {
      const value = await confirmer.promptText(message, { ...opts, initial });
      if (!value || value === opts.initial) return;
      if (await submit(value)) return;
      initial = value;
    }
  }

  async function createBranchAt(startPoint: string): Promise<void> {
    await promptUntilDone(
      branchPrompt('New branch name', startPoint),
      { title: 'Create branch', confirmLabel: 'Create', placeholder: 'feature/my-branch', validate: (v) => refNameProblem(v, h.refKnowledge.localNames) },
      (name) => mutate('/branch', { name, start_point: startPoint, checkout: true }, 'Branch created', name),
    );
  }

  async function createTagAt(sha: string, annotated: boolean, initial?: { name: string; message: string | null }): Promise<void> {
    const name = await confirmer.promptText('Tag name', {
      title: annotated ? 'Create annotated tag' : 'Create tag',
      confirmLabel: 'Create',
      placeholder: 'v1.0.0',
      initial: initial?.name,
      validate: (v) => refNameProblem(v), // G-192
    });
    if (!name) return;
    let message: string | null = null;
    if (annotated) {
      message = await confirmer.promptText('Tag message', {
        title: 'Annotated tag message',
        confirmLabel: 'Create',
        placeholder: 'Release notes…',
        initial: initial?.message ?? undefined,
      });
      if (!message) return;
    }
    // Ask whether to push the new tag straight to origin (outward-facing).
    const push = await confirmOutward({
      verb: 'Push tag',
      title: 'Push tag to origin?',
      where: `origin · tag ${name}`,
      what: annotated ? `Annotated tag “${name}” (${message})` : `Lightweight tag “${name}” at ${sha.slice(0, 8)}`,
      who: 'Everyone with access to the remote sees the tag; CI or release jobs may react to it.',
    });
    const ok = await mutate(
      '/tag',
      // The dialog named origin: push there whatever the push default is.
      annotated ? { name, sha, message, push, remote: 'origin' } : { name, sha, push, remote: 'origin' },
      'Tag created',
      name,
    );
    // G-192: a refused tag (taken name) re-opens with the name and message that were typed.
    if (!ok) await createTagAt(sha, annotated, { name, message });
  }

  async function createBranchFrom(ref: string): Promise<void> {
    await promptUntilDone(
      branchPrompt('New branch name', ref),
      { title: 'Create branch', confirmLabel: 'Create', placeholder: 'feature/my-branch', validate: (v) => refNameProblem(v, h.refKnowledge.localNames) },
      (name) => mutate('/branch', { name, start_point: ref, checkout: true }, 'Branch created', name),
    );
  }

  async function renameBranch(from: string): Promise<void> {
    await promptUntilDone(
      `Rename branch “${from}” to`,
      { title: 'Rename branch', confirmLabel: 'Rename', initial: from, validate: (v) => refNameProblem(v, [...h.refKnowledge.localNames].filter((n) => n !== from)) },
      (to) => mutate('/branch/rename', { from, to }, 'Branch renamed', `${from} → ${to}`),
    );
  }

  /** Reset the checked-out branch to `c` (G-163). `head`: the HEAD the menu
   *  was built on (a HEAD that moved since is refused). Hard first saves the
   *  uncommitted changes as a recovery stash; the toast's Undo puts the old
   *  tip — and those changes — back. */
  async function resetTo(c: CommitInfo, head: string | null): Promise<void> {
    const targetRepo = h.repoId;
    const branch = h.refKnowledge.currentBranch ?? 'HEAD';
    const { value: mode } = await confirmer.choose(
      `Move ${branch} to ${c.short_sha} “${c.subject}”. Soft keeps the undone commits’ changes staged, Mixed keeps them unstaged, Hard matches the commit (uncommitted changes are saved to a recovery stash first).`,
      {
        title: `Reset ${branch}?`,
        options: [
          { label: 'Soft', value: 'soft', kind: 'normal' },
          { label: 'Mixed', value: 'mixed', kind: 'primary' },
          { label: 'Hard', value: 'hard', kind: 'danger' },
        ],
      },
    );
    if (!mode || h.repoId !== targetRepo) return;
    const reset = (body: Record<string, string | undefined>) =>
      api.post<ResetResp>(`/repos/${encodeURIComponent(targetRepo)}/reset`, body);
    try {
      const r = await reset({ sha: c.sha, mode, expected_head: head ?? undefined });
      if (h.repoId === targetRepo) await refreshAfter(r.status);
      const undo = async () => {
        try {
          const u = await reset({ sha: r.old_head, mode, expected_head: c.sha, restore: r.backup });
          if (h.repoId === targetRepo) await refreshAfter(u.status);
        } catch (err) {
          toastError('Couldn’t undo the reset', err);
        }
      };
      const saved = r.backup ? 'Uncommitted changes were saved to a recovery stash.' : undefined;
      toasts.push('success', `Reset ${branch} to ${c.short_sha}`, saved, 10_000, { action: { label: 'Undo', run: undo } });
    } catch (e) {
      toastError('Couldn’t reset the branch', e);
      if (h.repoId === targetRepo) await refreshAfter().catch(() => {});
    }
  }

  /** Move a branch you are not on up to its upstream (G-193); the daemon
   *  refuses (with the reason) anything that is not a clean fast-forward. */
  async function fastForward(name: string, upstream: string): Promise<void> {
    await mutate('/branch/fast-forward', { name }, 'Branch fast-forwarded', `${name} → ${upstream}`);
  }

  /** `remote` names WHICH remote the `alsoRemote` half deletes on; it is sent
   *  as `remote_name` on both the safe and the forced request (the daemon
   *  otherwise defaults to origin). */
  async function deleteLocalBranch(name: string, alsoRemote: boolean, remote = 'origin'): Promise<void> {
    const targetRepo = h.repoId;
    const ok = alsoRemote
      ? await confirmOutward({
          verb: 'Delete branch',
          title: 'Delete local and remote branch?',
          where: `${remote} · branch ${name}`,
          what: `Deletes local branch “${name}” and remote branch “${remote}/${name}”. This cannot be undone.`,
          who: 'Everyone with access to the remote loses this branch; open pull requests from it may close.',
          danger: true,
        })
      : await confirmer.ask(`Delete local branch “${name}”?`, {
          title: 'Delete branch',
          confirmLabel: 'Delete',
          danger: true,
        });
    if (!ok || h.repoId !== targetRepo) return;
    const okTitle = alsoRemote ? 'Branch deleted (local + remote)' : 'Branch deleted';
    // Safe delete first (`-d`): git refuses when the branch holds unmerged
    // commits. Only then ask again, explicitly, before escalating to `-D` —
    // deleting unmerged work deserves its own consent, not a blanket force.
    try {
      const s = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(targetRepo)}/branch/delete`, {
        name,
        remote: alsoRemote,
        ...(alsoRemote ? { remote_name: remote } : {}),
      });
      if (h.repoId === targetRepo) await refreshAfter(s);
      toasts.success(okTitle, name);
      return;
    } catch (e) {
      const msg = String((e as Error | null)?.message ?? e); // matched, never shown
      if (!/not fully merged/i.test(msg)) {
        toastError(`Couldn’t delete ${name}`, e);
        if (h.repoId === targetRepo) await refreshAfter().catch(() => {});
        return;
      }
      const force = await confirmer.ask(
        `“${name}” has commits that aren’t merged anywhere else. Force-delete it and DROP those commits? This cannot be undone.`,
        { title: 'Branch not fully merged', confirmLabel: 'Force delete', danger: true },
      );
      if (!force || h.repoId !== targetRepo) return;
      await mutate(
        '/branch/delete',
        { name, remote: alsoRemote, ...(alsoRemote ? { remote_name: remote } : {}), force: true },
        okTitle,
        name,
      );
    }
  }

  async function deleteRemoteBranch(name: string, remote = 'origin'): Promise<void> {
    const targetRepo = h.repoId;
    const full = `${remote}/${name}`;
    const ok = await confirmOutward({
      verb: `Delete ${full}`,
      title: 'Delete remote branch?',
      where: `${remote} · branch ${name}`,
      what: `Deletes remote branch “${full}”. Local branches are untouched. This cannot be undone.`,
      who: 'Everyone with access to the remote loses this branch; open pull requests from it may close.',
      danger: true,
    });
    if (!ok || h.repoId !== targetRepo) return;
    // Remote-only: leave any local branch of the same name intact. `remote_name`
    // pins WHICH remote — the daemon pushes `--delete` to that remote, not origin.
    await mutate(
      '/branch/delete',
      { name, remote: true, remote_name: remote, local: false, force: true },
      'Remote branch deleted',
      full,
    );
  }

  async function pushTag(name: string, remote = 'origin'): Promise<void> {
    const targetRepo = h.repoId;
    const ok = await confirmOutward({
      verb: 'Push tag',
      where: `${remote} · tag ${name}`,
      who: 'Everyone with access to the remote sees the tag; CI or release jobs may react to it.',
    });
    if (!ok || h.repoId !== targetRepo) return;
    await mutate('/tag/push', { name, remote }, 'Tag pushed', name);
  }

  async function deleteTag(name: string, remote: boolean, remoteName = 'origin'): Promise<void> {
    const targetRepo = h.repoId;
    const ok = remote // outward-facing like its push sibling: where + who (ux-design-5-15)
      ? await confirmOutward({ verb: 'Delete tag', where: `${remoteName} · tag ${name}`, danger: true,
          who: 'Everyone with access to the remote loses the tag; CI or release jobs may react.' })
      : await confirmer.ask(`Delete local tag “${name}”?`, { title: 'Delete tag', confirmLabel: 'Delete', danger: true });
    if (!ok || h.repoId !== targetRepo) return;
    await mutate('/tag/delete', { name, remote, remote_name: remoteName }, remote ? `Tag deleted on ${remoteName}` : 'Tag deleted', name);
  }

  /** Shared stash apply/pop runner: SHA-anchored (not positional index) so a
   *  renumbered stack can't apply the wrong entry; `mutate` routes conflicts
   *  directly into the Conflict Resolver with a durable banner. */
  async function runStashRestore(op: 'apply' | 'pop', s: StashInfo): Promise<void> {
    await mutate('/stash', { op, sha: s.sha }, op === 'pop' ? 'Stash popped' : 'Stash applied', stashShortMsg(s));
  }

  async function stashApply(s: StashInfo): Promise<void> {
    // SHA-anchored (not positional index): the backend resolves the live
    // stash@{N} so a renumbered stack can't apply the wrong entry.
    await runStashRestore('apply', s);
  }

  async function stashDrop(s: StashInfo): Promise<void> {
    const targetRepo = h.repoId;
    const ok = await confirmer.ask(
      `Drop ${s.ref} — “${stashShortMsg(s)}”? Its changes leave the stash list; the toast offers Undo.`,
      { title: 'Drop stash', confirmLabel: 'Drop', danger: true },
    );
    if (!ok || h.repoId !== targetRepo) return;
    // SHA-anchored drop — never trust a stale positional index.
    try {
      const st = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(targetRepo)}/stash`, { op: 'drop', sha: s.sha });
      if (h.repoId === targetRepo) await refreshAfter(st);
      toastStashDropped(targetRepo, s, (restored) => (h.repoId === targetRepo ? refreshAfter(restored) : Promise.resolve()));
    } catch (e) {
      toastError('Couldn’t drop the stash', e);
    }
  }

  /** Display name for a worktree: the last path segment. */
  function wtName(w: WorktreeInfo): string {
    return worktreeName(w);
  }

  /** True when this worktree is a different checkout than the open repo tab. */
  function isForeignWorktree(w: WorktreeInfo): boolean {
    if (w.prunable) return false;
    if (!h.currentRepoPath) return !w.is_main;
    return normPath(w.path) !== h.currentRepoPath;
  }

  /**
   * Open a linked (or main) worktree as its own git tab — never checkout the
   * branch into the current tree (git refuses: branch already checked out).
   * Registers the path via detect if needed, then opens/activates the tab.
   */
  async function openWorktree(w: WorktreeInfo): Promise<void> {
    if (w.prunable) {
      toasts.error('Couldn’t open the worktree', 'Its folder is gone — prune the stale entry first');
      return;
    }
    const path = normPath(w.path);
    if (h.currentRepoPath && path === h.currentRepoPath) {
      toasts.info('Already open', wtName(w));
      return;
    }
    // Prefer an already-registered repo at this path (any workspace).
    const existing = git.allRepos.find((r) => normPath(r.path) === path);
    if (existing) {
      git.openRepoTab(existing.id);
      toasts.success('Opened worktree', existing.name);
      return;
    }
    const parent = git.allRepos.find((r) => r.id === h.repoId);
    const wsId = h.workspaceId || parent?.workspace_id || ws.currentId;
    if (!wsId) {
      toasts.error('Couldn’t open worktree', 'No workspace available to register the worktree');
      return;
    }
    h.openWtBusy = w.path;
    try {
      const repo = await api.post<Repo>(`/workspaces/${encodeURIComponent(wsId)}/repos/detect`, { path: w.path });
      await git.loadAllRepos(true);
      git.openRepoTab(repo.id);
      toasts.success('Opened worktree', repo.name);
    } catch (e) {
      toastError('Couldn’t open worktree', e);
    } finally {
      h.openWtBusy = '';
    }
  }

  /**
   * Remove a worktree. Re-reads its status first (the sidebar row may be
   * stale, and the list probe is budgeted), then confirms with the specifics:
   * a clean tree gets a plain confirm, anything holding work (uncommitted /
   * untracked files, commits that exist only there, a lock) a force-remove
   * confirm naming each item. The branch is always kept.
   */
  async function wtRemove(w: WorktreeInfo): Promise<void> {
    const url = `/repos/${h.repoId}/worktrees`;
    let fresh: WorktreeInfo;
    h.openWtBusy = w.path;
    try {
      fresh = await api.get<WorktreeInfo>(`${url}/status?path=${encodeURIComponent(w.path)}`);
    } catch (e) {
      toastError('Couldn’t check the worktree', e);
      return;
    } finally {
      h.openWtBusy = '';
    }
    const plan = worktreeRemovePlan(fresh);
    if (plan.blocked) {
      toasts.error(plan.title, plan.message);
      return;
    }
    if (!(await confirmer.ask(plan.message, { title: plan.title, confirmLabel: plan.confirmLabel, danger: true }))) return;
    const finishRemoved = async (nextList: WorktreeInfo[], label: string): Promise<void> => {
      h.worktrees = nextList;
      toasts.success('Worktree removed', label);
      const removedNorm = normPath(w.path);
      const removedRepo = git.allRepos.find((r) => normPath(r.path) === removedNorm);
      const removedSelf = removedRepo?.id === h.repoId || (h.currentRepoPath !== '' && h.currentRepoPath === removedNorm);
      if (removedRepo) {
        git.closeRepoTab(removedRepo.id);
        if (removedSelf) {
          const mainWt = nextList.find((x) => x.is_main);
          const mainRepo = mainWt ? git.allRepos.find((r) => normPath(r.path) === normPath(mainWt.path)) : null;
          if (mainRepo) git.openRepoTab(mainRepo.id);
        }
        void git.loadAllRepos(true);
      }
      if (!removedSelf) {
        // Refresh refs immediately so the branch's worktree lock badge clears.
        await refreshAfter().catch(() => {});
      }
    };

    h.openWtBusy = w.path;
    try {
      const nextList = await api.post<WorktreeInfo[]>(`${url}/remove`, { path: w.path, force: plan.force });
      await finishRemoved(nextList, w.branch ? `${wtName(w)} · branch “${w.branch}” kept` : wtName(w));
    } catch (e) {
      // Something changed between the check and the remove (an agent wrote a
      // file): the daemon's 409 names it — ask again, explicitly, to force.
      if (e instanceof ApiError && e.status === 409 && !plan.force && /isn.t safe to remove/.test(e.message)) {
        const force = await confirmer.ask(`${e.message}\n\nThis cannot be undone.`, {
          title: 'Force-remove worktree',
          confirmLabel: 'Force remove',
          danger: true,
        });
        if (force) {
          try {
            const nextList = await api.post<WorktreeInfo[]>(`${url}/remove`, { path: w.path, force: true });
            await finishRemoved(nextList, wtName(w));
          } catch (e2) {
            toastError('Couldn’t remove the worktree', e2);
          }
        }
      } else {
        toastError('Couldn’t remove the worktree', e);
      }
    } finally {
      h.openWtBusy = '';
    }
  }

  // Dialogs the refs sidebar mounts: the stash browser (open on a stash
  // SHA, '' = newest) and the bulk branch delete (pre-ticked names).
  const dialogs = $state<{ stash: string | null; branches: string[] | null; branchesTab: 'local' | 'remote' }>({ stash: null, branches: null, branchesTab: 'local' });
  function openStashBrowser(s?: StashInfo): void {
    dialogs.stash = s?.sha ?? '';
  }
  function openBranchCleanup(preselect: string[] = [], tab: 'local' | 'remote' = 'local'): void {
    dialogs.branchesTab = tab;
    dialogs.branches = preselect;
  }

  async function stashPop(s: StashInfo): Promise<void> {
    await runStashRestore('pop', s);
  }

  async function wtPrune(): Promise<void> {
    try {
      h.worktrees = await api.post<WorktreeInfo[]>(`/repos/${encodeURIComponent(h.repoId)}/worktrees/prune`, {});
      toasts.success('Pruned', 'Stale worktree entries removed');
    } catch (e) {
      toastError('Couldn’t prune the worktrees', e);
    }
  }

  async function subUpdate(path?: string): Promise<void> {
    try {
      h.submodules = await api.post<SubmoduleInfo[]>(`/repos/${encodeURIComponent(h.repoId)}/submodules/update`, {
        path: path ?? null,
      });
      toasts.success('Submodules updated', path ?? 'all');
    } catch (e) {
      toastError('Couldn’t update the submodule', e);
    }
  }

  /** Switch branches. NEVER pulls, fetches or merges — a dirty tree is cleared
   *  with stash → switch → restore (for both `create` values; the remote-row
   *  double-click used to dead-end on it), and bringing the branch up to date
   *  is the separate, explicit Pull action. Runs nested submodule preflight
   *  before switching when submodules exist (OT-13.08). */
  async function checkout(branch: string, create: boolean): Promise<void> {
    h.checkoutBusy = branch;
    try {
      if (h.submodules.length > 0) {
        const proceed = await confirmDirtySubmodulesBeforeCheckout(h.repoId, branch, (msg, opts) =>
          confirmer.ask(msg, opts),
        );
        if (!proceed) return;
      }
      const s = await git.checkout(h.repoId, { branch, create });
      adoptRefsRev();
      toasts.success(create ? 'Branch created' : `Switched to ${branch}`, create ? branch : undefined);
      await refreshAfterCheckout(s, false);
      void followSubmodules(h.repoId); // opt-in (G-102)
    } catch (e) {
      if (isDirtyGitRefusal(e)) {
        const ok = await confirmer.ask(
          `Your uncommitted changes overlap files that differ on “${branch}”. Otto will stash them, switch, and restore them on “${branch}”. Nothing is pulled or merged.`,
          { title: 'Stash, switch & restore', confirmLabel: 'Stash & switch', danger: false },
        );
        if (ok) {
          try {
            const s = await git.checkout(h.repoId, { branch, create, auto_stash: true });
            adoptRefsRev();
            if (s.changes.some((c) => c.kind === 'conflicted')) {
              toasts.warn(
                `Switched to ${branch} — restoring your changes hit conflicts`,
                'Open "Resolve conflicts".',
              );
            } else {
              toasts.success(
                `Switched to ${branch}`,
                'Your changes were restored; a recovery backup remains in Stashes.',
              );
            }
            await refreshAfterCheckout(s, true);
            void followSubmodules(h.repoId);
          } catch (e2) {
            // The switch landed but the restore didn't — the daemon's message
            // already ends with "run `git stash pop`".
            toastError(`Switched to ${branch}, but couldn’t restore your changes`, e2);
            await refreshAfter().catch(() => {});
          }
        }
      } else {
        toastError('Couldn’t check out the branch', e);
      }
    } finally {
      h.checkoutBusy = '';
    }
  }

  function checkoutRemote(b: RefBranch): void {
    holdDiff();
    void checkoutRemoteRef(b.name);
  }

  /** Check out a REMOTE-tracking ref (`origin/x`, `upstream/x`) the way every
   *  git client does: switch to the local twin when one exists (a `create`
   *  there died with "a branch named 'x' already exists"); otherwise create
   *  `x` AT that remote ref with tracking. Only `origin/*` may go through the
   *  checkout route's create (it bases on `origin/<name>`) — any other remote
   *  creates from its own ref via `/branch`, which used to fork `x` from the
   *  current HEAD instead and toast "Branch created". */
  async function checkoutRemoteRef(remoteRef: string): Promise<void> {
    const localName = remoteRef.replace(/^[^/]+\//, '');
    if (h.refKnowledge.localNames.has(localName)) return checkout(localName, false);
    if (remoteRef.startsWith('origin/')) return checkout(localName, true);
    h.checkoutBusy = localName;
    try {
      if (h.submodules.length > 0) {
        const proceed = await confirmDirtySubmodulesBeforeCheckout(h.repoId, remoteRef, (msg, opts) =>
          confirmer.ask(msg, opts),
        );
        if (!proceed) return;
      }
      const s = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(h.repoId)}/branch`, {
        name: localName,
        start_point: remoteRef,
        checkout: true,
      });
      toasts.success('Branch created', `${localName} tracking ${remoteRef}`);
      await refreshAfterCheckout(s, false);
      void followSubmodules(h.repoId); // opt-in (G-102)
    } catch (e) {
      toastError('Couldn’t check out the branch', e);
    } finally {
      h.checkoutBusy = '';
    }
  }

  /** Pull the CURRENT branch (the only branch a pull can target) and re-read the
   *  graph — new commits are exactly what a pull produces. */
  async function pullCurrent(): Promise<void> {
    await runPull(h.repoId, h.onstatus);
    await refreshAfter().catch(() => {});
  }

  /** Replay the current branch onto `onto`, after saying how much will move.
   *  A conflicting rebase comes back 200 with `op_in_progress` — `mutate`
   *  already routes that to the resolver. */
  async function rebaseOnto(onto: string): Promise<void> {
    const { currentBranch } = h.refKnowledge;
    if (!currentBranch) return;
    let commits: number | string = '?';
    let risk = '';
    try {
      const p = await api.get<RebasePreview>(
        `/repos/${h.repoId}/rebase-preview?onto=${encodeURIComponent(onto)}`,
      );
      commits = p.commits;
      const files = p.conflicted_files ?? [];
      // G-256: say before the rebase what it is likely to conflict in.
      if (files.length) risk = ` It will likely conflict in ${plural(files.length, 'file')}: ${files.slice(0, 5).join(', ')}${files.length > 5 ? ', …' : ''}.`;
      else if (p.unknown) risk = ' Otto couldn’t check it for conflicts.';
    } catch {
      // Preview is advisory — a repo whose daemon predates it still rebases.
    }
    const st = git.statusById[h.repoId];
    const published = typeof commits === 'number' && st ? rebasePublishedNote(commits, st.upstream, st.ahead) : '';
    const ok = await confirmer.ask(
      `Rebase \`${currentBranch}\` onto \`${onto}\`? ${typeof commits === 'number' ? plural(commits, 'commit') : '? commits'} will be replayed; conflicts open the resolver.${risk}${published} Uncommitted changes are stashed and restored afterwards.`,
      { title: 'Rebase', confirmLabel: 'Rebase', danger: false },
    );
    if (ok) await mutate('/rebase', { onto, auto_stash: true }, 'Rebased', onto);
  }

  return {
    clip,
    normalizeFlowName,
    startFlowBranch,
    cherryPick,
    revertCommit,
    createBranchAt,
    createTagAt,
    createBranchFrom,
    renameBranch,
    fastForward,
    resetTo,
    deleteLocalBranch,
    deleteRemoteBranch,
    pushTag,
    deleteTag,
    stashApply,
    stashDrop,
    stashPop,
    dialogs,
    refreshAfter,
    openStashBrowser,
    openBranchCleanup,
    wtName,
    isForeignWorktree,
    openWorktree,
    wtRemove,
    wtPrune,
    subUpdate,
    checkout,
    checkoutRemote,
    checkoutRemoteRef,
    pullCurrent,
    rebaseOnto,
  };
}
