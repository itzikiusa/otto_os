// GET /usage/limits, shared: the Usage page's "Remaining" and the Threads
// sidebar's meter read the same answer from ONE poller (60 s while the page is
// visible), which runs while either is on screen.
import { nowMinute } from './now.svelte';
import { api } from '../api/client';
import type { LimitsResp } from '../api/types/usage-limits';
import { loadErrorText } from '../loadError';
import { pollWhileVisible, type Poller } from '../poll';
import { syncResource, type ResourceSync } from '../resourceSync';

const LIMITS_MS = 60_000;
/** Unfocused (the window behind other apps, the meter still drawn), the
 *  5-hour / 7-day windows are re-read once the answer is this old, not every
 *  minute all night. */
const UNFOCUSED_MS = 300_000;
const unfocused = (): boolean => typeof document !== 'undefined' && !document.hasFocus();

class LimitsStore {
  data = $state.raw<LimitsResp | null>(null);
  error = $state<string | null>(null);
  loading = $state(true);
  /** Reset labels must advance even when the visible, unfocused page skips network polls. */
  lastReadAt = $state(0);
  get now(): number {
    return Math.max(this.lastReadAt, nowMinute());
  }
  private poller: Poller | null = null;
  private sync: ResourceSync | null = null;
  /** A check was switched or run in another window: the next tick reads, also unfocused. */
  private changed = false;
  private refs = 0;
  private authEpoch = 0;
  resetAuthContext(): void {
    ++this.authEpoch;
    this.data = this.error = null;
    this.lastReadAt = 0;
    this.finishRefresh();
    this.loading = true;
  }
  private forceRefresh = false;
  private refreshTask?: Promise<void>;
  private settle?: () => void;
  private finishRefresh(): void {
    this.forceRefresh = false;
    this.settle?.();
    this.settle = this.refreshTask = undefined;
  }
  /** Back in front after the slow unfocused pace: read now if past the cadence. */
  private onFocus = (): void => {
    if (Date.now() - this.lastReadAt >= LIMITS_MS) this.poller?.now({ background: true, ifIdle: true });
  };

  /** Keep polling while mounted; returns the release. An answer younger than
   *  the cadence is not re-read on mount (the Agents meter remounts per visit). */
  mount(): () => void {
    if (this.refs++ === 0) {
      const fresh = this.data !== null && this.error === null && Date.now() - this.lastReadAt < LIMITS_MS;
      this.poller = pollWhileVisible(
        async (signal) => {
          const epoch = this.authEpoch;
          const current = () => !signal.aborted && epoch === this.authEpoch;
          const before = this.data;
          const force = this.forceRefresh;
          this.forceRefresh = false;
          const changed = this.changed;
          this.changed = false;
          // Skipped only on a tick: an explicit refresh() (loading / force) always reads.
          if (!force && !changed && !this.loading && this.data && this.error === null && !this.data.save_pending && unfocused() && Date.now() - this.lastReadAt < UNFOCUSED_MS) return;
          try {
            const resp = force
              ? await api.get<LimitsResp>('/usage/limits?refresh=1', signal, { noDedupe: true })
              : await api.get<LimitsResp>('/usage/limits', signal, { noDedupe: changed });
            if (current()) this.set(resp);
          } catch (e) {
            if (!current() || this.data !== before) return;
            this.error = loadErrorText(e);
            // Every consumer, including the Threads meter, sees historical rows.
            if (this.data) this.data = { ...this.data, accounts: this.data.accounts.map(a =>
              a.status === 'ok' ? { ...a, status: 'stale' as const } : a) };
            return false;
          } finally {
            if (current()) {
              if (force) this.finishRefresh();
              if (!this.forceRefresh) this.loading = false;
            }
          }
        },
        { ms: LIMITS_MS, immediate: !fresh },
      );
      this.sync = syncResource({
        kinds: ['usage_limits'],
        ignoreOwn: true, // the control applies its own answer
        refetch: () => {
          this.changed = true;
          this.poller?.now({ background: true });
        },
      });
      if (typeof window !== 'undefined') window.addEventListener('focus', this.onFocus);
    }
    return () => {
      if (--this.refs === 0) {
        this.poller?.stop();
        this.poller = null;
        this.sync?.stop();
        this.sync = null;
        this.loading = this.data === null;
        this.finishRefresh();
        if (typeof window !== 'undefined') {
          window.removeEventListener('focus', this.onFocus);
        }
      }
    };
  }

  /** Button and pull share the next forced read, including a queued poll. */
  refresh(): Promise<void> {
    if (!this.poller) return Promise.resolve();
    if (this.refreshTask) return this.refreshTask;
    const task = this.refreshTask = new Promise<void>(resolve => { this.settle = resolve; });
    this.forceRefresh = true;
    this.loading = true;
    this.poller.now();
    return task;
  }

  /** A fresher answer from another call (a Claude check). */
  set(resp: LimitsResp): void {
    // A manual Claude check and the poll can finish out of order.
    if (this.data && Date.parse(resp.generated_at) < Date.parse(this.data.generated_at)) return;
    // A newer envelope can contain an older passive reading for one named
    // profile. Never copy rows to another login, a removed row or an opt-out.
    const previous = new Map(this.data?.accounts.map(a => [a.key, a]));
    const accounts = resp.accounts.map(a => {
      const old = previous.get(a.key);
      if (old?.taken_at && a.taken_at && a.account_id && old.provider === a.provider && old.account_id === a.account_id
        && old.source === a.source && !old.check?.enabled && !a.check?.enabled
        && !a.limit_reached && Date.parse(old.taken_at) > Date.parse(a.taken_at)) {
        return { ...old, check: a.check, status: 'stale' as const, reason: 'The provider returned an older reading.' };
      }
      return a;
    });
    this.data = { ...resp, accounts };
    this.error = null;
    this.lastReadAt = Date.now();
  }
}

export const limits = new LimitsStore();
if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', () => limits.resetAuthContext());
