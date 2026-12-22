import { safeJsonParse } from '../../lib/safeJson.ts';
// A worktree belongs to its main repository. Each linked worktree folder maps
// to its main checkout (and branch), read with `GET /repos/{id}/worktrees`
// once per repo a thread works in — never per row — and remembered across
// reloads, so project names, badges, groups, the filter, ⌘K and project
// scripts all resolve a worktree thread through its main checkout.
import { api } from '../../lib/api/client';
import type { Repo, WorktreeInfo } from '../../lib/api/types';
import { lsGet, lsSet } from '../../lib/storage';

const KEY = 'otto.threads.worktrees';
const norm = (p: string | null | undefined): string => (p ?? '').trim().replace(/\/+$/, '');
/** The daemon writes `/private/var/…`, a thread's cwd may say `/var/…`. */
const canon = (p: string): string => p.replace(/^\/private(?=\/(?:var|tmp)\/)/, '');

type Linked = { main: string; branch: string | null };

function load(): Record<string, Linked> {
  try {
    return safeJsonParse<Record<string, Linked>>(lsGet(KEY), {});
  } catch {
    return {};
  }
}

const WORKTREE_TTL_MS = 15_000;

class WorktreeProjects {
  /** canonical linked-worktree path → its main checkout and branch. */
  private linked = $state.raw<Record<string, Linked>>(load());
  /** Repo → the store's `sideRev` its worktrees were last read at. */
  private asked = new Map<string, number>();
  private inFlight = new Map<string, Promise<WorktreeInfo[]>>();
  private cached = new Map<string, { list: WorktreeInfo[]; at: number }>();

  /** Deduplicated in-flight + short-TTL fetch of `/repos/{id}/worktrees?light=true`. */
  fetchLight(repoId: string, opts?: { force?: boolean }): Promise<WorktreeInfo[]> {
    const hit = this.cached.get(repoId);
    if (!opts?.force && hit && Date.now() - hit.at < WORKTREE_TTL_MS) return Promise.resolve(hit.list);
    const pending = this.inFlight.get(repoId);
    if (pending) return pending;
    const p = api
      .get<WorktreeInfo[]>(`/repos/${encodeURIComponent(repoId)}/worktrees?light=true`)
      .then((list) => {
        this.cached.set(repoId, { list, at: Date.now() });
        return list;
      })
      .finally(() => {
        if (this.inFlight.get(repoId) === p) this.inFlight.delete(repoId);
      });
    this.inFlight.set(repoId, p);
    return p;
  }

  /** The linked worktree `cwd` is in (its main checkout, branch), else null. */
  of(cwd: string | null | undefined): Linked | null {
    const c = canon(norm(cwd));
    if (!c) return null;
    for (const wt in this.linked) if (c === wt || c.startsWith(`${wt}/`)) return this.linked[wt];
    return null;
  }

  /** A thread folder's project: its main checkout when in a worktree (written
   *  the way the folder is), else the folder itself. */
  root(cwd: string | null | undefined): string {
    const c = norm(cwd);
    const main = this.of(c)?.main;
    if (!main) return c;
    return c.startsWith('/private/') ? main : canon(main);
  }

  /** Learn a repo's worktrees: once, and again when `rev` says they may have
   *  changed (added, removed, or switched to another branch). */
  ensure(repo: Repo, rev = 0): void {
    const at = this.asked.get(repo.id);
    if (at === rev) return;
    this.asked.set(repo.id, rev);
    void this.fetchLight(repo.id, { force: at !== undefined })
      .then((list) => {
        const main = list.find((w) => w.is_main);
        if (!main) return;
        const next = Object.fromEntries(Object.entries(this.linked).filter(([, v]) => v.main !== main.path));
        for (const w of list) if (!w.is_main && !w.prunable) next[canon(norm(w.path))] = { main: main.path, branch: w.branch };
        if (JSON.stringify(next) === JSON.stringify(this.linked)) return;
        this.linked = next;
        lsSet(KEY, JSON.stringify(next));
      })
      .catch(() => this.asked.delete(repo.id));
  }

  /** A worktree Otto just made: known at once, confirmed by the next read. */
  note(repo: Repo, wt: WorktreeInfo): void {
    this.linked = { ...this.linked, [canon(norm(wt.path))]: { main: repo.path, branch: wt.branch } };
    lsSet(KEY, JSON.stringify(this.linked));
    this.asked.delete(repo.id);
    this.cached.delete(repo.id);
  }
}

export const worktreeProjects = new WorktreeProjects();
