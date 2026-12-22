// An unedited file on screen follows the disk. The Git refresh reloads clean tabs of a
// repository, but not an ignored file, a folder without Git, a file outside the project or
// a Remote SSH one. The daemon's project watcher names the files on screen that changed
// (`POST /ide/fs/watch` `files` → `ide_fs_changed`); one it cannot follow is asked about
// every few seconds. Asking sends the hash held here (`If-None-Match`: nothing comes back
// while it matches), and only a file that changed is loaded again.
// A tab with unsaved edits belongs to ideDiskChange.svelte.ts.

import { api, ApiError } from '../../../lib/api/client';
import type { IdeFileReadResp, IdeFsWatchReq, IdeFsWatchResp } from '../../../lib/api/types';
import { newId } from '../../../lib/id';
import { pollWhileVisible, type Poller } from '../../../lib/poll';
import { findContainingRoot } from '../shell/ideProjectHelpers';
import type { IdeOpenTab } from './ideTypes';
import type { IdeDiskWatchHost } from './ideDiskChange.svelte';
import { LEASE_HEARTBEAT_MS } from './ideTreeLive';

export interface IdeCleanTabHost extends IdeDiskWatchHost {
  readonly activePath: string | null;
  readonly splitPath: string | null;
}

const LOCAL_MS = 5_000;
const SSH_MS = 30_000;
const RECHECK_MS = 1_500;

export class IdeCleanTabWatch {
  readonly clientId = newId();
  /** Files the last check did not find. A save may replace a file in two steps, so one miss proves nothing. */
  private missing = new Set<string>();
  private posted = '';
  private postedAt = 0;
  /** Files on screen the daemon watches for us. */
  private followed = new Set<string>();

  private shown(host: IdeCleanTabHost): IdeOpenTab[] {
    return host.tabs.filter((t) => (t.path === host.activePath || t.path === host.splitPath) && !/^(?:untitled|jdt|jar):/i.test(t.path));
  }

  private clean(host: IdeCleanTabHost, t: IdeOpenTab): boolean {
    return host.tabs.includes(t) && !t.loading && !t.error && !t.crashRecovery && !t.dirty && host.getBuffer(t.path) === t.savedContent;
  }

  /** What the effect that calls `now()` depends on: other files on screen, or one loaded, saved or clean again. */
  key(host: IdeCleanTabHost): string {
    return JSON.stringify(this.shown(host).map((t) => [t.path, t.sha256, t.loading, t.dirty]));
  }

  /** How long until the next look: watched files need only the lease's heartbeat. */
  cadence(host: IdeCleanTabHost): number {
    if (host.target.kind === 'ssh') return SSH_MS;
    if (this.missing.size) return RECHECK_MS;
    return this.shown(host).every((t) => this.followed.has(t.path)) ? LEASE_HEARTBEAT_MS : LOCAL_MS;
  }

  /** Tell the daemon which files are on screen (again before it forgets). */
  private async lease(host: IdeCleanTabHost, signal: AbortSignal): Promise<void> {
    if (host.target.kind !== 'local' || !host.target.root) return this.release();
    const body: IdeFsWatchReq = { client_id: this.clientId, roots: host.projectRoots.map((r) => r.path), dirs: [], files: this.shown(host).map((t) => t.path) };
    if (!body.files?.length) return this.release();
    const key = JSON.stringify(body);
    if (key === this.posted && Date.now() - this.postedAt < LEASE_HEARTBEAT_MS * 0.8) return;
    this.posted = key;
    this.postedAt = Date.now();
    try {
      const resp = await api.bg.post<IdeFsWatchResp>('/ide/fs/watch', body, signal);
      this.followed = new Set(resp?.files ?? []);
    } catch {
      this.posted = '';
      this.followed.clear();
    }
  }

  private release(): void {
    this.followed.clear();
    if (!this.posted) return;
    this.posted = '';
    api.bg.post('/ide/fs/watch', { client_id: this.clientId, roots: [], dirs: [] } satisfies IdeFsWatchReq).catch(() => {}); // the daemon expires it anyway
  }

  /** Resolves false when a read failed (the poller then waits longer). */
  async check(host: IdeCleanTabHost, reload: (path: string) => Promise<unknown>, signal: AbortSignal): Promise<boolean> {
    if (host.collabIsGuest) return true;
    await this.lease(host, signal); // first: a change after the read below is then an event
    const shown = this.shown(host).filter((t) => t.sha256 && this.clean(host, t));
    for (const p of this.missing) if (!shown.some((t) => t.path === p)) this.missing.delete(p);
    const target = host.target;
    const results = await Promise.all(shown.map(async (t) => {
      const sha = t.sha256;
      const current = (): boolean => !signal.aborted && host.target === target && t.sha256 === sha && this.clean(host, t);
      const root = findContainingRoot(t.path, host.projectRoots)?.path ?? target.root;
      try {
        const res = await api.getConditional<IdeFileReadResp>(`/ide/fs/file?${host.targetQuery({ root, path: t.path })}`, `"${sha}"`, signal);
        this.missing.delete(t.path);
        if (!res.notModified && res.data.sha256 !== sha && current()) await reload(t.path);
        return true;
      } catch (e) {
        if (!(e instanceof ApiError && e.status === 404 && target.kind === 'local')) return false;
        if (!this.missing.has(t.path)) this.missing.add(t.path);
        else if (current()) { this.missing.delete(t.path); await reload(t.path); }
        return true;
      }
    }));
    return results.every(Boolean);
  }

  /** `resync`: events may be lost and the lease with them (the daemon restarted), so it is posted again now. */
  start(host: IdeCleanTabHost, reload: (path: string) => Promise<unknown>): Poller & { resync(): void } {
    const cadence = (): number => this.cadence(host);
    const poller = pollWhileVisible((signal) => this.check(host, reload, signal), {
      get ms() { return cadence(); },
      // The heartbeat keeps its pace out of focus and after failed reads: slower, the lease would run out.
      get maxMs() { const ms = cadence(); return ms === LEASE_HEARTBEAT_MS ? ms : undefined; },
    });
    return {
      ...poller,
      resync: () => { this.postedAt = 0; poller.now({ background: true }); },
      stop: () => { poller.stop(); this.release(); },
    };
  }
}
