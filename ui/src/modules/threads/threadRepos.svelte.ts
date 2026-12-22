// Resolve the git repo behind a thread's folder, even when nobody registered
// it. A path prefix can hide a nested checkout. Confirm an open folder via
// `POST /workspaces/{id}/repos/detect` (finds the enclosing repo and registers
// it, idempotently), cached per folder. Keyed by the folder as written, so a
// `/var/…` cwd still maps to the daemon's canonical `/private/var/…` repo path.
import { api } from '../../lib/api/client';
import { isOttoWorktree } from '../../lib/flowWorktree';
import { loadErrorText } from '../../lib/loadError';
import type { Repo } from '../../lib/api/types';
import { git } from '../../lib/stores/git.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { repoForCwd } from './threadsHelpers';

/** Said instead of a repository for a folder Otto made for a run's agents. */
const OTTO_FOLDER = 'This folder was made by Otto for a run and is deleted with it. The run’s changes are in Factory, on its Build step.';

const norm = (p: string | null | undefined): string => (p ?? '').trim().replace(/\/+$/, '');

class ThreadRepos {
  /** `${workspaceId}\0${folder}` → its repo (null = not inside a git repo). Absent = not asked yet. */
  private byCwd = $state<Record<string, Repo | null>>({});
  private failures = $state<Record<string, string>>({});
  private inflight = new Set<string>();

  private cacheKey(cwd: string, workspaceId: string | null): string {
    return `${workspaceId ?? ''}\0${cwd}`;
  }

  private knownFor(cwd: string, workspaceId: string | null): Repo | null {
    const all = [...git.repos, ...git.allRepos];
    if (workspaceId) {
      return repoForCwd(cwd, all.filter((r) => r.workspace_id === workspaceId));
    }
    return repoForCwd(cwd, all);
  }

  /** The repo for `cwd`, scoped to `workspaceId` so two workspaces sharing a
   *  checkout never cross-resolve each other's repository or hosting account (#33). */
  repoFor(cwd: string | null | undefined, workspaceId?: string | null, lookup: 'visible' | 'missing' | 'cached' = 'visible'): Repo | null {
    const c = norm(cwd);
    if (!c) return null;
    const wid = workspaceId ?? ws.currentId ?? ws.scratch?.id ?? null;
    const known = this.knownFor(c, wid);
    if (known && norm(known.path) === c) return known;
    const key = this.cacheKey(c, wid);
    if (key in this.byCwd) {
      const checked = this.byCwd[key];
      return known && known.id === checked?.id ? known : checked;
    }
    // A background row can use its existing match without registering
    // every subfolder. A visible pane confirms the actual worktree first.
    if (lookup !== 'visible' && known) return known;
    // Asking about it would register it as a repository of this workspace.
    if (lookup === 'cached' || isOttoWorktree(c)) return null;
    // Never write state from inside the read (a template / $derived).
    queueMicrotask(() => void this.detect(c, wid, key));
    return null;
  }

  /** Viewing the combined inbox should not register repositories in
   *  other workspaces. A visible thread pane still detects its own repo. */
  forInbox(cwd: string | null | undefined, workspaceId: string | null | undefined): Repo | null {
    return this.repoFor(cwd, workspaceId, workspaceId && workspaceId === ws.currentId ? 'missing' : 'cached');
  }

  /** Whether `cwd` has been resolved for `workspaceId` (so a null repo means "not a git repo"). */
  checked(cwd: string | null | undefined, workspaceId?: string | null): boolean {
    const c = norm(cwd);
    if (!c) return true;
    const wid = workspaceId ?? ws.currentId ?? ws.scratch?.id ?? null;
    const key = this.cacheKey(c, wid);
    return key in this.byCwd || isOttoWorktree(c) || norm(this.knownFor(c, wid)?.path) === c;
  }

  /** Why `cwd` has no repository to show when Otto made the folder for a run:
   *  a fact to say, not a failure to retry. Null for any other folder. */
  ottoFolder(cwd: string | null | undefined, workspaceId?: string | null): string | null {
    const wid = workspaceId ?? ws.currentId ?? ws.scratch?.id ?? null;
    const c = norm(cwd);
    return isOttoWorktree(c) && norm(this.knownFor(c, wid)?.path) !== c ? OTTO_FOLDER : null;
  }

  error(cwd: string | null | undefined, workspaceId?: string | null): string | null {
    const wid = workspaceId ?? ws.currentId ?? ws.scratch?.id ?? null;
    const c = norm(cwd);
    if (this.ottoFolder(c, wid)) return null;
    return this.failures[this.cacheKey(c, wid)] ?? null;
  }

  retry(cwd: string | null | undefined, workspaceId?: string | null): void {
    const wid = workspaceId ?? ws.currentId ?? ws.scratch?.id ?? null;
    const key = this.cacheKey(norm(cwd), wid);
    delete this.failures[key];
    delete this.byCwd[key];
  }

  /** Forget cached answers (the sidebar's Refresh), so folders are re-checked. */
  reset(): void {
    this.byCwd = {};
    this.failures = {};
  }

  private async detect(cwd: string, workspaceId: string | null, key: string): Promise<void> {
    if (key in this.byCwd || this.inflight.has(key)) return;
    this.inflight.add(key);
    let repo: Repo | null = null;
    try {
      // No workspace to register into: say "not a git repository", never spin.
      if (workspaceId) repo = await api.post<Repo>(`/workspaces/${encodeURIComponent(workspaceId)}/repos/detect`, { path: cwd });
    } catch (error) {
      // Never offer actions on an unverified ancestor if detection failed.
      if (this.knownFor(cwd, workspaceId)) this.failures[key] = loadErrorText(error);
    } finally {
      this.inflight.delete(key);
    }
    this.byCwd = { ...this.byCwd, [key]: repo };
    if (repo) git.ensureStatus(repo.id);
  }
}

export const threadRepos = new ThreadRepos();
