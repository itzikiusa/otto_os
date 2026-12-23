// Live working-tree status coalescer for `GitStore` (IU-1).
// Trailing-debounces `repo_status_changed` bursts (300 ms) and defers HTTP
// `/repos/{id}/status` reads to `liveDirty` when neither the Git page, the
// RightPanel Git tab, nor a subscribed view (IDE / Thread) is active.

import { mergeTouched, type TouchedPaths } from '../gitLivePaths';
import { mapLimit } from '../poll';

export const GIT_LIVE_DEBOUNCE_MS = 300;
/** Repos re-read at once when many are owed one (back on Git, a reconnect). */
const FLUSH_LIMIT = 3;

/** True when the browser URL hash is currently on the Git module route. */
export function isGitRouteActive(): boolean {
  if (typeof location === 'undefined') return false;
  const h = location.hash;
  return h === '#/git' || h.startsWith('#/git/') || h.startsWith('#/git?');
}

function isDocHidden(): boolean {
  return typeof document !== 'undefined' && document.hidden;
}

export interface GitLiveHost {
  /** An open tab or the primary repo: any Git surface shows it. */
  isTracked(repoId: string): boolean;
  /** A status is held: some view may show it again, so a change is owed. */
  isHeld(repoId: string): boolean;
  runRefresh(repoId: string, hadPending: boolean, taken: TouchedPaths | undefined, movedRefs: boolean): Promise<void>;
}

export class GitLiveController {
  private pending = new Map<string, TouchedPaths>();
  private refs = new Set<string>();
  private inFlight = new Set<string>();
  private dirty = new Set<string>();
  private subs = new Map<string, number>();
  private timers = new Map<string, ReturnType<typeof setTimeout>>();
  private surfaceRefs = 0;
  private hiddenWait = false;
  private readonly host: GitLiveHost;
  private readonly debounceMs: number;

  constructor(host: GitLiveHost, debounceMs = GIT_LIVE_DEBOUNCE_MS) {
    this.host = host;
    this.debounceMs = debounceMs;
  }

  /** Number of active explicit subscribers for `repoId`. */
  subCount(repoId: string): number {
    return this.subs.get(repoId) ?? 0;
  }

  /** True when `repoId` is currently marked dirty (deferred while hidden or off-page). */
  isDirty(repoId: string): boolean {
    return this.dirty.has(repoId);
  }

  /** True when a live Git surface is currently showing `repoId`. */
  isActiveFor(repoId: string): boolean {
    return (this.subs.get(repoId) ?? 0) > 0 || (this.surfaceActive && this.host.isTracked(repoId));
  }

  /** True while the Git page or a Git panel is showing. */
  get surfaceActive(): boolean {
    return this.surfaceRefs > 0 || isGitRouteActive();
  }

  /** Repos with at least one explicit subscriber. */
  subscribed(): string[] {
    return [...this.subs.keys()];
  }

  /** Register an active Git page / Git panel surface; flushes deferred dirty repos immediately. */
  enterSurface(): () => void {
    this.surfaceRefs++;
    if (!isDocHidden()) this.flushDirty();
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      this.surfaceRefs = Math.max(0, this.surfaceRefs - 1);
    };
  }

  /** Subscribe a mounted view (IDE / RightPanel Git / Thread card) to live status updates. */
  subscribe(repoId: string): () => void {
    this.subs.set(repoId, (this.subs.get(repoId) ?? 0) + 1);
    if (!isDocHidden() && this.dirty.delete(repoId)) {
      void this.refreshNow(repoId);
    }
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      const next = (this.subs.get(repoId) ?? 1) - 1;
      if (next <= 0) this.subs.delete(repoId);
      else this.subs.set(repoId, next);
    };
  }

  /** Record a `repo_status_changed` event: defer if hidden/off-page, else trailing-debounce. */
  applyChanged(repoId: string, paths?: string[] | null, refs?: boolean): void {
    // Nobody shows it and nothing is held: the next view reads it anyway.
    if (!this.host.isTracked(repoId) && !this.host.isHeld(repoId) && (this.subs.get(repoId) ?? 0) === 0) return;
    this.pending.set(repoId, mergeTouched(this.pending.get(repoId), paths));
    if (refs ?? !paths?.length) this.refs.add(repoId);

    if (isDocHidden()) {
      this.dirty.add(repoId);
      this.armVisibilityFlush();
      return;
    }
    if (!this.isActiveFor(repoId)) {
      this.dirty.add(repoId);
      return;
    }
    if (this.inFlight.has(repoId)) {
      this.dirty.add(repoId);
      return;
    }
    this.scheduleDebounced(repoId);
  }

  /** Events for these repos may have been missed (a reconnect, a lapsed
   *  watcher): assume anything changed. Shown ones re-read now, in this order;
   *  the rest when something shows them. */
  missed(repoIds: Iterable<string>): void {
    for (const id of repoIds) {
      this.pending.set(id, null);
      this.refs.add(id);
      this.dirty.add(id);
    }
    if (isDocHidden()) this.armVisibilityFlush();
    else this.flushDirty();
  }

  /** Flush all dirty repos that currently have an active surface, a few at a time. */
  flushDirty(): void {
    if (isDocHidden()) return;
    void mapLimit([...this.dirty].filter((id) => this.isActiveFor(id)), FLUSH_LIMIT, async (id) => {
      if (isDocHidden() || !this.isActiveFor(id) || !this.dirty.delete(id)) return;
      await this.refreshNow(id);
    });
  }

  private scheduleDebounced(repoId: string): void {
    const prev = this.timers.get(repoId);
    if (prev !== undefined) clearTimeout(prev);
    const t = setTimeout(() => {
      this.timers.delete(repoId);
      if (isDocHidden() || !this.isActiveFor(repoId)) {
        this.dirty.add(repoId);
        if (isDocHidden()) this.armVisibilityFlush();
        return;
      }
      void this.refreshNow(repoId);
    }, this.debounceMs);
    this.timers.set(repoId, t);
  }

  private armVisibilityFlush(): void {
    if (this.hiddenWait || typeof document === 'undefined') return;
    this.hiddenWait = true;
    const onVisible = (): void => {
      if (document.hidden) return;
      document.removeEventListener('visibilitychange', onVisible);
      this.hiddenWait = false;
      this.flushDirty();
    };
    document.addEventListener('visibilitychange', onVisible);
  }

  private async refreshNow(repoId: string): Promise<void> {
    const pendingTimer = this.timers.get(repoId);
    if (pendingTimer !== undefined) {
      clearTimeout(pendingTimer);
      this.timers.delete(repoId);
    }
    if (this.inFlight.has(repoId)) {
      this.dirty.add(repoId);
      return;
    }
    this.inFlight.add(repoId);
    const had = this.pending.has(repoId);
    const taken = had ? this.pending.get(repoId) : new Set<string>();
    this.pending.delete(repoId);
    const movedRefs = this.refs.delete(repoId);
    try {
      await this.host.runRefresh(repoId, had, taken, movedRefs);
    } finally {
      this.inFlight.delete(repoId);
      if (this.dirty.has(repoId) && !isDocHidden() && this.isActiveFor(repoId)) {
        this.dirty.delete(repoId);
        void this.refreshNow(repoId);
      }
    }
  }
}
