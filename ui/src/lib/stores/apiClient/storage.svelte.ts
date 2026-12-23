// The API client's storage gauge (perf2 N2): what the home workspace's history
// and automation runs occupy, and applying its retention now. Split out of
// apiClient.svelte.ts; the store forwards `storage`, `loadStorage`,
// `refreshStorage` and `applyRetention`.

import { api } from '../../api/client';
import { toasts } from '../../toast.svelte';
import { loadErrorText } from '../../loadError';
import type { ApiClientStorage, Id } from '../../api/types';
import type { ApiClientStore } from '../apiClient.svelte';
import { RELOAD_FRESH_MS } from './model';

/** The store members this part reads and calls (its whole contract with the façade). */
export type StorageHost = Pick<ApiClientStore, 'base' | 'wsId' | 'loadHistory'>;

export class ApiStorageGauge {
  storage: ApiClientStorage | null = $state.raw(null);
  private storageAt: { wid: Id; at: number } | null = null;
  private storageSeq = 0;

  constructor(private readonly host: StorageHost) {}

  /** Another workspace's client shows now. */
  reset(): void { this.storage = null; this.storageAt = null; }

  /** Load the gauge (at most once a minute per workspace; the daemon caches
   *  it too). Best-effort: no gauge just hides the line. */
  async loadStorage(opts: { force?: boolean } = {}): Promise<void> {
    const wid = this.host.wsId();
    if (!wid) return;
    if (!opts.force && this.storageAt?.wid === wid && Date.now() - this.storageAt.at < RELOAD_FRESH_MS) return;
    await this.read(false);
  }

  /** Requests were sent while the gauge shows: new figures in place; a failed
   *  read keeps the last ones. */
  refreshStorage(): Promise<boolean> { return this.read(true); }

  private async read(quiet: boolean): Promise<boolean> {
    const wid = this.host.wsId(), base = this.host.base();
    if (!wid || !base) return true;
    const seq = ++this.storageSeq;
    const current = () => seq === this.storageSeq && this.host.wsId() === wid;
    if (!quiet) this.storageAt = { wid, at: Date.now() };
    try {
      const s = await api.get<ApiClientStorage>(`${base}/storage`, undefined, { noDedupe: quiet });
      if (current()) { this.storage = s; this.storageAt = { wid, at: Date.now() }; }
      return true;
    } catch {
      if (!quiet && current()) this.storage = null;
      return false;
    }
  }

  /** Apply the workspace's (just saved) retention now and refresh the gauge
   *  and the history list. Only deletes what the configured limits say. */
  async applyRetention(): Promise<boolean> {
    const wid = this.host.wsId();
    const base = this.host.base();
    if (!wid || !base) return false;
    ++this.storageSeq;
    try {
      const s = await api.post<ApiClientStorage>(`${base}/storage/prune`, {});
      if (this.host.wsId() !== wid) return true;
      ++this.storageSeq;
      this.storage = s;
      this.storageAt = { wid, at: Date.now() };
      void this.host.loadHistory();
      return true;
    } catch (e) {
      toasts.error('Couldn’t apply retention', loadErrorText(e));
      return false;
    }
  }
}
