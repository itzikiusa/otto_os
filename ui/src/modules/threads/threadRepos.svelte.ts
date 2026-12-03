// Resolve the git repo behind a thread's folder, even when nobody registered
// it: a folder no registered repo contains goes through the existing
// `POST /workspaces/{id}/repos/detect` (finds the enclosing repo and registers
// it, idempotently), cached per folder. Keyed by the folder as written, so a
// `/var/…` cwd still maps to the daemon's canonical `/private/var/…` repo path.
import { api } from '../../lib/api/client';
import type { Repo } from '../../lib/api/types';
import { git } from '../../lib/stores/git.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { repoForCwd } from './threadsHelpers';

const norm = (p: string | null | undefined): string => (p ?? '').trim().replace(/\/+$/, '');

class ThreadRepos {
  /** `${workspaceId}\0${folder}` → its repo (null = not inside a git repo). Absent = not asked yet. */
  private byCwd = $state<Record<string, Repo | null>>({});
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
  repoFor(cwd: string | null | undefined, workspaceId?: string | null): Repo | null {
    const c = norm(cwd);
    if (!c) return null;
    const wid = workspaceId ?? ws.currentId ?? ws.scratch?.id ?? null;
    const known = this.knownFor(c, wid);
    if (known) return known;
    const key = this.cacheKey(c, wid);
    if (key in this.byCwd) return this.byCwd[key];
    // Never write state from inside the read (a template / $derived).
    queueMicrotask(() => void this.detect(c, wid, key));
    return null;
  }

  /** Whether `cwd` has been resolved for `workspaceId` (so a null repo means "not a git repo"). */
  checked(cwd: string | null | undefined, workspaceId?: string | null): boolean {
    const c = norm(cwd);
    if (!c) return true;
    const wid = workspaceId ?? ws.currentId ?? ws.scratch?.id ?? null;
    const key = this.cacheKey(c, wid);
    return key in this.byCwd || this.knownFor(c, wid) !== null;
  }

  /** Forget cached answers (the sidebar's Refresh), so folders are re-checked. */
  reset(): void {
    this.byCwd = {};
  }

  private async detect(cwd: string, workspaceId: string | null, key: string): Promise<void> {
    if (key in this.byCwd || this.inflight.has(key)) return;
    this.inflight.add(key);
    let repo: Repo | null = null;
    try {
      // No workspace to register into: say "not a git repository", never spin.
      if (workspaceId) repo = await api.post<Repo>(`/workspaces/${encodeURIComponent(workspaceId)}/repos/detect`, { path: cwd });
    } catch {
      repo = null; // not inside a git repo (or this workspace can't register one)
    } finally {
      this.inflight.delete(key);
    }
    this.byCwd = { ...this.byCwd, [key]: repo };
    if (repo) git.ensureStatus(repo.id);
  }
}

export const threadRepos = new ThreadRepos();
