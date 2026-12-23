import { safeJsonParse } from '../../lib/safeJson.ts';
// A worktree belongs to its main repository. Each linked worktree folder maps
// to its main checkout (and branch), read with `GET /repos/{id}/worktrees`
// once per repo a thread works in — never per row — again when its refs or
// worktrees change, and remembered across reloads, so project names, badges,
// groups, the filter, ⌘K and project scripts all resolve a worktree thread
// through its main checkout.
import { api } from '../../lib/api/client';
import type { Repo, WorktreeInfo } from '../../lib/api/types';
import { appLive, onLive } from '../../lib/live';
import { mapLimit } from '../../lib/poll';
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
/** A fetch or a rebase moves many refs: one read after the burst. */
const REREAD_DELAY_MS = 500;
/** A reconnect names every repo: this many are read at once. */
const REREADS_AT_ONCE = 2;
const docHidden = (): boolean => typeof document !== 'undefined' && document.visibilityState === 'hidden';

class WorktreeProjects {
  /** canonical linked-worktree path → its main checkout and branch. */
  private linked = $state.raw<Record<string, Linked>>(load());
  /** Repo → the store's `sideRev` its worktrees were last read at. */
  private asked = new Map<string, number>();
  private inFlight = new Map<string, Promise<WorktreeInfo[]>>();
  private cached = new Map<string, { list: WorktreeInfo[]; at: number }>();
  /** Repos to read again once the burst is over (or the read in flight ends). */
  private stale = new Set<string>();
  private timer: ReturnType<typeof setTimeout> | null = null;
  private rereading = false;
  /** Folders of threads no repo explains, as last seen. */
  private unexplained: Set<string> | null = null;

  /** Deduplicated in-flight + short-TTL fetch of `/repos/{id}/worktrees?light=true`.
   *  `quiet`: nobody waits for it, so it goes in the background lane. */
  fetchLight(repoId: string, opts?: { force?: boolean; quiet?: boolean }): Promise<WorktreeInfo[]> {
    const hit = this.cached.get(repoId);
    if (!opts?.force && hit && Date.now() - hit.at < WORKTREE_TTL_MS) return Promise.resolve(hit.list);
    const pending = this.inFlight.get(repoId);
    if (pending) return pending;
    const p = (opts?.quiet ? api.bg : api)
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

  /** Learn a repo's worktrees: once (or again after `note`), and again when
   *  `rev` says they may have changed (added, removed, switched). */
  ensure(repo: Repo, rev = 0): void {
    const at = this.asked.get(repo.id);
    if (at === rev) return;
    this.asked.set(repo.id, rev);
    if (at !== undefined) {
      this.changed(repo.id);
      return;
    }
    void this.fetchLight(repo.id)
      .then((list) => this.learn(list))
      .catch(() => this.asked.delete(repo.id));
  }

  private learn(list: WorktreeInfo[]): void {
    const main = list.find((w) => w.is_main);
    if (!main) return;
    const next = Object.fromEntries(Object.entries(this.linked).filter(([, v]) => v.main !== main.path));
    for (const w of list) if (!w.is_main && !w.prunable) next[canon(norm(w.path))] = { main: main.path, branch: w.branch };
    if (JSON.stringify(next) === JSON.stringify(this.linked)) return;
    this.linked = next;
    lsSet(KEY, JSON.stringify(next));
  }

  /** A repo's refs or worktrees may have changed (every repo when unnamed).
   *  Only repos a thread works in are read; a failed read keeps what is known. */
  changed(repoId?: string): void {
    for (const id of repoId === undefined ? this.asked.keys() : [repoId]) if (this.asked.has(id)) this.stale.add(id);
    if (this.stale.size === 0 || this.timer !== null) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.reread();
    }, REREAD_DELAY_MS);
  }

  /** Read the stale repos again, a few at a time; a hidden window waits until it is shown. */
  async reread(): Promise<void> {
    if (this.rereading) return; // the loop below takes what was added
    this.rereading = true;
    // A burst that still runs (`timer`) reads when it is over.
    while (this.stale.size > 0 && this.timer === null && !docHidden()) {
      await mapLimit([...this.stale], REREADS_AT_ONCE, async (id) => {
        // One in flight may have looked before the change: once more when it is done.
        const pending = this.inFlight.get(id);
        if (pending) await pending.catch(() => {});
        if (docHidden()) return;
        this.stale.delete(id);
        await this.fetchLight(id, { force: true, quiet: true }).then((list) => this.learn(list)).catch(() => {});
      });
    }
    this.rereading = false;
  }

  /** The folders of threads that belong to no known repo or worktree. A new
   *  one may be a worktree git just made: look once. */
  unknown(folders: readonly string[]): void {
    const seen = this.unexplained;
    this.unexplained = new Set([...(seen ?? []), ...folders]);
    if (seen && folders.some((f) => !seen.has(f))) this.changed();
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

if (typeof window !== 'undefined') {
  onLive(['repo_status_changed'], (ev) => {
    if (ev.refs === true && typeof ev.repo_id === 'string') worktreeProjects.changed(ev.repo_id);
  });
  appLive.onResync(() => worktreeProjects.changed());
  if (typeof document !== 'undefined') document.addEventListener('visibilitychange', () => void worktreeProjects.reread());
}
