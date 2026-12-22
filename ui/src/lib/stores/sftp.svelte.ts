// SFTP browser store — one live browse session per open SSH connection.
//
// Drives the daemon's `/connections/{id}/sftp/*` routes (which shell out to the
// system `sftp` binary). State is keyed by connection id so a SftpBrowser
// instance can hold its own cwd / entries while other connections keep theirs.
// Remembers the last-used LOCAL download dir in localStorage so repeat
// downloads default sensibly.

import { api } from '../api/client';
import { loadErrorText } from '../loadError';
import type {
  SftpTransfer,
  SftpTransferReq,
  SftpDownloadResp,
  SftpEntry,
  SftpListResp,
  SftpReadResp,
} from '../api/types';

const LOCAL_DIR_KEY = 'otto_sftp_local_dir';

/** The default local download dir: the daemon user's ~/Downloads. */
function defaultLocalDir(): string {
  return '~/Downloads';
}

/** Per-connection browse state. A class (not a plain object) so the
 *  `states` record doesn't deep-proxy it: `entries` is `$state.raw` — a
 *  50k-entry directory is replaced wholesale on every listing, never mutated. */
class SftpState {
  /** Current remote directory (absolute). */
  cwd = $state('');
  entries = $state.raw<SftpEntry[]>([]);
  /** The daemon cut the listing at its 20k-entry cap. */
  truncated = $state(false);
  loading = $state(false);
  error = $state('');
  /** True once an initial list has resolved (so the UI can distinguish
   *  "never loaded" from "loaded but empty"). */
  loaded = $state(false);
  attempted = $state(false);
  transfers = $state.raw<SftpTransfer[]>([]);
}

/** Shared read-only empty state so `sftp.state(id)` never allocates a new
 *  reactive class instance inside `$derived` before `ensure(id)` runs. */
const EMPTY_SFTP_STATE = new SftpState();

function blankState(): SftpState {
  return new SftpState();
}

interface TransferWaiter {
  transferId: string;
  /** Poll generation active at waiter registration; only a poll started AFTER
   *  this generation may treat an absent transfer ID as missing/failed. */
  registeredAtGen: number;
  resolve: (t: SftpTransfer) => void;
  reject: (err: Error) => void;
}

interface TransferPollerSlot {
  timer: ReturnType<typeof setTimeout> | null;
  running: boolean;
  stopped: boolean;
  onVis: (() => void) | null;
  refs: number;
  waiters: Set<TransferWaiter>;
  errorHandlers: Set<(err: unknown) => void>;
}

class SftpStore {
  /** connection id → state. */
  private states: Record<string, SftpState> = $state({});
  private listInFlight = new Map<string, { ac: AbortController; seq: number }>();
  private listSeq = 0;
  private transferPollSeq = 0;
  private transfersInFlight = new Map<string, Promise<void>>();
  private pollers = new Map<string, TransferPollerSlot>();

  /** Pure read of a connection's browse state — safe to call inside a `$derived`
   *  or template. Returns the shared empty state if the browse session hasn't
   *  been created yet; call `list()` (from an effect/handler) to create and
   *  populate the real one. */
  state(connId: string): SftpState {
    return this.states[connId] ?? EMPTY_SFTP_STATE;
  }

  /** Get-or-create the persistent, mutable state record for a connection. Only
   *  call from effects/handlers (never inside a `$derived`/template). */
  private ensure(connId: string): SftpState {
    if (!this.states[connId]) {
      this.states = { ...this.states, [connId]: blankState() };
    }
    return this.states[connId];
  }

  /** The remembered local download dir (defaults to ~/Downloads). */
  get localDir(): string {
    try { return localStorage.getItem(LOCAL_DIR_KEY) ?? defaultLocalDir(); }
    catch { return defaultLocalDir(); }
  }
  set localDir(dir: string) {
    if (!dir) return;
    try { localStorage.setItem(LOCAL_DIR_KEY, dir); } catch { /* private mode / quota */ }
  }

  /** List a remote path (empty/undefined → the server resolves pwd).
   *  Submitting a second path while a slow listing is pending aborts the
   *  superseded request and navigates to the latest requested path (#51). */
  async list(connId: string, path?: string): Promise<void> {
    const s = this.ensure(connId);
    const prev = this.listInFlight.get(connId);
    if (prev) prev.ac.abort();
    const ac = new AbortController();
    const seq = ++this.listSeq;
    this.listInFlight.set(connId, { ac, seq });
    s.attempted = true;
    s.loading = true;
    s.error = '';
    try {
      const q = path ? `?path=${encodeURIComponent(path)}` : '';
      const resp = await api.get<SftpListResp>(`/connections/${encodeURIComponent(connId)}/sftp/list${q}`, ac.signal);
      if (this.listInFlight.get(connId)?.seq !== seq || ac.signal.aborted) return;
      s.cwd = resp.path;
      s.entries = resp.entries;
      s.truncated = resp.truncated === true;
      s.loaded = true;
    } catch (e) {
      if (this.listInFlight.get(connId)?.seq !== seq || ac.signal.aborted) return;
      s.error = loadErrorText(e);
    } finally {
      if (this.listInFlight.get(connId)?.seq === seq) {
        this.listInFlight.delete(connId);
        s.loading = false;
      }
    }
  }

  /** Navigate into a sub-path (or any absolute path). */
  async navigate(connId: string, path: string): Promise<void> {
    await this.list(connId, path);
  }

  /** Go to the parent of the current dir. */
  async up(connId: string): Promise<void> {
    const cwd = this.state(connId).cwd;
    const parent = parentPath(cwd);
    if (parent && parent !== cwd) await this.list(connId, parent);
  }

  /** Re-list the current dir. */
  async refresh(connId: string): Promise<void> {
    const cwd = this.state(connId).cwd;
    await this.list(connId, cwd || undefined);
  }

  /** Read the folder on screen again in the background (sftp has no push).
   *  Nothing is touched when it did not change, the user moved on, or the read
   *  failed (`false`, so a poll backs off). `apply` wraps the swap of the rows. */
  async refreshQuietly(connId: string, apply: (swap: () => void) => unknown = (swap) => swap()): Promise<boolean> {
    const s = this.state(connId);
    if (!s.loaded || s.loading || s.error || this.listInFlight.has(connId)) return true;
    const { cwd } = s;
    // Any listing asked for meanwhile (a click, the refresh after a rename) is newer.
    const seq = this.listSeq;
    try {
      const resp = await api.get<SftpListResp>(`/connections/${encodeURIComponent(connId)}/sftp/list?path=${encodeURIComponent(cwd)}`);
      if (seq !== this.listSeq || this.state(connId) !== s || s.cwd !== cwd) return true;
      const truncated = resp.truncated === true;
      if (truncated === s.truncated && JSON.stringify(resp.entries) === JSON.stringify(s.entries)) return true;
      await apply(() => {
        s.entries = resp.entries;
        s.truncated = truncated;
      });
      return true;
    } catch {
      return false;
    }
  }

  /** Join the cwd with a child name into an absolute remote path. */
  childPath(connId: string, name: string): string {
    const cwd = this.state(connId).cwd || '/';
    return cwd.endsWith('/') ? `${cwd}${name}` : `${cwd}/${name}`;
  }

  /** Download a remote file to a chosen local dir (returns the result). */
  async download(connId: string, remotePath: string, localDir: string): Promise<SftpDownloadResp> {
    this.localDir = localDir;
    const transfer = await this.transfer(connId, { direction: 'download', remote_path: remotePath, local_path: localDir });
    return { local_path: transfer.local_path, bytes: transfer.bytes };
  }

  /** Upload a local file into the current remote dir. */
  async upload(connId: string, localPath: string): Promise<void> {
    await this.transfer(connId, { direction: 'upload', local_path: localPath, remote_path: this.childPath(connId, baseName(localPath)) });
  }

  /** Upload a local file directly to an explicit remote path (reusing the single transfer poller). */
  async uploadTo(connId: string, localPath: string, remotePath: string): Promise<void> {
    await this.transfer(connId, { direction: 'upload', local_path: localPath, remote_path: remotePath });
  }

  async loadTransfers(connId: string): Promise<void> {
    const inflight = this.transfersInFlight.get(connId);
    if (inflight) return inflight;
    const pollStartGen = ++this.transferPollSeq;
    const p = (async () => {
      const list = await api.get<SftpTransfer[]>(`/connections/${encodeURIComponent(connId)}/sftp/transfers`);
      this.ensure(connId).transfers = list;
      this.settleWaiters(connId, list, pollStartGen);
    })().finally(() => {
      if (this.transfersInFlight.get(connId) === p) this.transfersInFlight.delete(connId);
    });
    this.transfersInFlight.set(connId, p);
    return p;
  }

  async cancelTransfer(connId: string, id: string): Promise<void> {
    await api.post(`/connections/${encodeURIComponent(connId)}/sftp/transfers/${encodeURIComponent(id)}/cancel`, {});
    await this.loadTransfers(connId);
  }

  /** Retain the ONE shared transfer poller for `connId` while a browser pane is open. */
  retainTransferPoller(connId: string, onError?: (err: unknown) => void): () => void {
    const slot = this.ensurePoller(connId, true);
    slot.refs++;
    if (onError) slot.errorHandlers.add(onError);
    return () => {
      slot.refs = Math.max(0, slot.refs - 1);
      if (onError) slot.errorHandlers.delete(onError);
      this.maybeStopPoller(connId);
    };
  }

  private ensurePoller(connId: string, immediate: boolean): TransferPollerSlot {
    const existing = this.pollers.get(connId);
    if (existing && !existing.stopped) {
      if (immediate && !existing.running) {
        if (existing.timer !== null) {
          clearTimeout(existing.timer);
          existing.timer = null;
        }
        void this.tickPoller(connId, existing);
      }
      return existing;
    }
    const slot: TransferPollerSlot = {
      timer: null,
      running: false,
      stopped: false,
      onVis: null,
      refs: 0,
      waiters: new Set(),
      errorHandlers: new Set(),
    };
    if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
      slot.onVis = () => {
        if (!document.hidden && !slot.stopped && !slot.running && slot.timer === null) {
          void this.tickPoller(connId, slot);
        }
      };
      document.addEventListener('visibilitychange', slot.onVis);
    }
    this.pollers.set(connId, slot);
    if (immediate) void this.tickPoller(connId, slot);
    else this.schedulePoller(connId, slot);
    return slot;
  }

  private pollIntervalMs(connId: string, slot: TransferPollerSlot): number {
    if (slot.waiters.size > 0) return 500;
    const live = this.state(connId).transfers.some((t) => t.status === 'running' || t.status === 'finalizing');
    return live ? 1500 : 15_000;
  }

  private schedulePoller(connId: string, slot: TransferPollerSlot): void {
    if (slot.stopped || slot.timer !== null) return;
    if (typeof document !== 'undefined' && document.hidden && slot.waiters.size === 0) return;
    const ms = this.pollIntervalMs(connId, slot);
    slot.timer = setTimeout(() => {
      slot.timer = null;
      if (!slot.stopped) void this.tickPoller(connId, slot);
    }, ms);
  }

  private async tickPoller(connId: string, slot: TransferPollerSlot): Promise<void> {
    if (slot.stopped || slot.running) return;
    slot.running = true;
    try {
      await this.loadTransfers(connId);
    } catch (error) {
      this.stopPollerSlot(connId, slot);
      const err = error instanceof Error ? error : new Error(loadErrorText(error));
      for (const w of [...slot.waiters]) {
        slot.waiters.delete(w);
        w.reject(err);
      }
      for (const h of [...slot.errorHandlers]) h(error);
      return;
    } finally {
      slot.running = false;
    }
    if (!slot.stopped && (slot.refs > 0 || slot.waiters.size > 0)) {
      this.schedulePoller(connId, slot);
    }
  }

  private stopPollerSlot(connId: string, slot: TransferPollerSlot): void {
    slot.stopped = true;
    if (slot.timer !== null) {
      clearTimeout(slot.timer);
      slot.timer = null;
    }
    if (slot.onVis && typeof document !== 'undefined' && typeof document.removeEventListener === 'function') {
      document.removeEventListener('visibilitychange', slot.onVis);
      slot.onVis = null;
    }
    if (this.pollers.get(connId) === slot) this.pollers.delete(connId);
  }

  private settleWaiters(connId: string, list: readonly SftpTransfer[], pollStartGen: number): void {
    const slot = this.pollers.get(connId);
    if (!slot || slot.waiters.size === 0) return;
    for (const w of [...slot.waiters]) {
      const current = list.find((t) => t.id === w.transferId);
      if (!current) {
        // Ignore polls that started before this waiter was registered so an
        // in-flight GET from before the upload POST never rejects the upload.
        if (pollStartGen > w.registeredAtGen) {
          slot.waiters.delete(w);
          w.reject(new Error('Transfer is no longer available; refresh to check its status.'));
        }
      } else if (current.status === 'completed') {
        slot.waiters.delete(w);
        w.resolve(current);
      } else if (current.status !== 'running' && current.status !== 'finalizing') {
        slot.waiters.delete(w);
        w.reject(new Error(current.error ?? `Transfer ${current.status}`));
      }
    }
    this.maybeStopPoller(connId);
  }

  private maybeStopPoller(connId: string): void {
    const slot = this.pollers.get(connId);
    if (!slot) return;
    if (slot.refs === 0 && slot.waiters.size === 0) {
      this.stopPollerSlot(connId, slot);
    }
  }

  private async transfer(connId: string, body: SftpTransferReq): Promise<SftpTransfer> {
    const started = await api.post<SftpTransfer>(`/connections/${encodeURIComponent(connId)}/sftp/transfers`, body);
    const state = this.ensure(connId);
    state.transfers = [...state.transfers, started];
    if (started.status === 'completed') return started;
    if (started.status !== 'running' && started.status !== 'finalizing') {
      throw new Error(started.error ?? `Transfer ${started.status}`);
    }
    return new Promise<SftpTransfer>((resolve, reject) => {
      const slot = this.ensurePoller(connId, false);
      slot.waiters.add({
        transferId: started.id,
        registeredAtGen: this.transferPollSeq,
        resolve,
        reject,
      });
    });
  }

  /** Create a directory under the current cwd. */
  async mkdir(connId: string, name: string): Promise<void> {
    await api.post(`/connections/${encodeURIComponent(connId)}/sftp/mkdir`, { path: this.childPath(connId, name) });
  }

  /** Remove a remote entry (rmdir for dirs, rm for files). */
  async remove(connId: string, path: string, isDir: boolean): Promise<void> {
    await api.post(`/connections/${encodeURIComponent(connId)}/sftp/remove`, { path, dir: isDir });
  }

  /** Rename/move a remote entry within the current dir (new basename). */
  async rename(connId: string, fromPath: string, toName: string): Promise<void> {
    const dir = parentPath(fromPath) || this.state(connId).cwd;
    const to = dir.endsWith('/') ? `${dir}${toName}` : `${dir}/${toName}`;
    await api.post(`/connections/${encodeURIComponent(connId)}/sftp/rename`, { from: fromPath, to });
  }

  /** Read a small remote file as text for the in-app viewer. */
  async readText(connId: string, path: string): Promise<SftpReadResp> {
    return api.get<SftpReadResp>(
      `/connections/${encodeURIComponent(connId)}/sftp/read?path=${encodeURIComponent(path)}`,
    );
  }

  /** Drop a connection's state (on browser close). */
  reset(connId: string): void {
    const slot = this.pollers.get(connId);
    if (slot) this.stopPollerSlot(connId, slot);
    const { [connId]: _drop, ...rest } = this.states;
    this.states = rest;
  }
}

/** Parent dir of an absolute POSIX path ("/a/b/c" → "/a/b", "/" → "/"). */
function parentPath(p: string): string {
  if (!p || p === '/') return '/';
  const trimmed = p.replace(/\/+$/, '');
  const idx = trimmed.lastIndexOf('/');
  if (idx <= 0) return '/';
  return trimmed.slice(0, idx);
}

/** Last path component of a local or remote path. */
function baseName(p: string): string {
  const trimmed = p.replace(/[\\/]+$/, '');
  const idx = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  return idx >= 0 ? trimmed.slice(idx + 1) : trimmed;
}

export const sftp = new SftpStore();
