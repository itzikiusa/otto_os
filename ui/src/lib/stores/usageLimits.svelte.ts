// GET /usage/limits, shared: the Usage page's "Remaining" and the Threads
// sidebar's meter read the same answer from ONE poller (120 s while the page is
// visible), which runs while either is on screen.
import { api } from '../api/client';
import type { LimitsResp } from '../api/types/usage-limits';
import { loadErrorText } from '../loadError';
import { pollWhileVisible, type Poller } from '../poll';

const LIMITS_MS = 120_000;
/** Unfocused (the window behind other apps, the meter still drawn), the
 *  5-hour / 7-day windows are re-read once the answer is this old, not every
 *  minute all night. */
const UNFOCUSED_MS = 300_000;
const unfocused = (): boolean => typeof document !== 'undefined' && !document.hasFocus();

class LimitsStore {
  data = $state<LimitsResp | null>(null);
  error = $state<string | null>(null);
  loading = $state(true);
  /** The clock "resets in" and the stale verdict are read against (moves with every poll). */
  now = $state(Date.now());
  private poller: Poller | null = null;
  private refs = 0;
  private forceRefresh = false;
  /** Back in front after the slow unfocused pace: read now if past the cadence. */
  private onFocus = (): void => {
    if (Date.now() - this.now >= LIMITS_MS) this.poller?.now({ background: true });
  };

  /** Keep polling while mounted; returns the release. An answer younger than
   *  the cadence is not re-read on mount (the Agents meter remounts per visit). */
  mount(): () => void {
    if (this.refs++ === 0) {
      const fresh = this.data !== null && this.error === null && Date.now() - this.now < LIMITS_MS;
      this.poller = pollWhileVisible(
        async (signal) => {
          const force = this.forceRefresh;
          this.forceRefresh = false;
          // Skipped only on a tick: an explicit refresh() (loading / force) always reads.
          if (!force && !this.loading && this.data && this.error === null && unfocused() && Date.now() - this.now < UNFOCUSED_MS) return;
          try {
            this.data = force
              ? await api.get<LimitsResp>('/usage/limits?refresh=1', signal, { noDedupe: true })
              : await api.get<LimitsResp>('/usage/limits', signal);
            this.error = null;
          } catch (e) {
            if (signal.aborted) return;
            this.error = loadErrorText(e);
            return false;
          } finally {
            if (!this.forceRefresh) this.loading = false;
            this.now = Date.now();
          }
        },
        { ms: LIMITS_MS, immediate: !fresh },
      );
      if (typeof window !== 'undefined') window.addEventListener('focus', this.onFocus);
    }
    return () => {
      if (--this.refs === 0) {
        this.poller?.stop();
        this.poller = null;
        if (typeof window !== 'undefined') window.removeEventListener('focus', this.onFocus);
      }
    };
  }

  refresh(): void {
    this.forceRefresh = true;
    this.loading = true;
    this.poller?.now();
  }

  /** A fresher answer from another call (a Claude check). */
  set(resp: LimitsResp): void {
    this.data = resp;
    this.error = null;
    this.now = Date.now();
  }
}

export const limits = new LimitsStore();
