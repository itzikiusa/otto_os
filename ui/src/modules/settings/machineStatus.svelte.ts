// `GET /machine/status`, shared by the status-bar machine chip and Settings ▸
// Daemon ▸ Machine resources. Polled only while one of them is mounted
// (`watch()` returns the release), on a calm cadence through the shared
// poller: paused while the window is hidden, no overlapping requests, backed
// off after failures. The load average is a one-minute average, so a faster
// cadence would only re-read the same number. No event carries it, so this
// is the one poll the shell keeps (30 s; Settings ▸ Machine resources the same).
import { untrack } from 'svelte';
import { api } from '../../lib/api/client';
import { loadErrorText } from '../../lib/loadError';
import { pollWhileVisible, type Poller } from '../../lib/poll';
import type { MachineStatus } from '../../lib/api/types/machine';

export const MACHINE_POLL_MS = 30_000;
/** A window left open behind other apps still draws the chip, but nobody
 *  reads it every 30 s (it was 125 reads an hour all night): unfocused, the
 *  answer is re-read once it is this old. */
const UNFOCUSED_MS = 120_000;

const unfocused = (): boolean => typeof document !== 'undefined' && !document.hasFocus();

class MachineStatusStore {
  status: MachineStatus | null = $state(null);
  /** The last read failed (an older daemon without the route, or offline). */
  error = $state('');
  private readAt = 0;
  private poller: Poller | null = null;
  private watchers = 0;
  /** Back in front after the slow unfocused pace: read now if past the cadence. */
  private onFocus = (): void => {
    if (Date.now() - this.readAt >= MACHINE_POLL_MS) this.poller?.now({ background: true, ifIdle: true });
  };

  /** Keep the status fresh while the caller is mounted. Use as
   *  `$effect(() => machineStatus.watch())` — the release is the cleanup. */
  watch(): () => void {
    // Started from effects: nothing read here may become their dependency.
    return untrack(() => {
      this.watchers += 1;
      this.poller ??= pollWhileVisible(
        async (signal) => {
          if (this.status && !this.error && unfocused() && Date.now() - this.readAt < UNFOCUSED_MS) return;
          try {
            this.status = await api.get<MachineStatus>('/machine/status', signal);
            this.readAt = Date.now();
            this.error = '';
          } catch (e) {
            if (signal.aborted) return;
            this.error = loadErrorText(e);
            return false;
          }
        },
        { ms: MACHINE_POLL_MS },
      );
      if (this.watchers === 1 && typeof window !== 'undefined') window.addEventListener('focus', this.onFocus);
      let released = false;
      return () => {
        if (released) return;
        released = true;
        this.watchers -= 1;
        if (this.watchers > 0) return;
        this.poller?.stop();
        this.poller = null;
        if (typeof window !== 'undefined') window.removeEventListener('focus', this.onFocus);
      };
    });
  }

  /** Read again now (a settings save changed the thresholds). */
  refresh(): void {
    this.poller?.now({ background: true });
  }
}

export const machineStatus = new MachineStatusStore();
