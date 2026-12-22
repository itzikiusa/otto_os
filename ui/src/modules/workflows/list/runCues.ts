// Which `workflow_run_updated` events change a row of the Workflows tab. The
// daemon sends one per step; a row shows only its running count and the last
// run's result, so a run counts when it is new, waits on a person, is answered
// or ends.
import type { LiveEvent } from '../../../lib/live';

const TERMINAL = new Set(['success', 'error', 'canceled']);
const KEEP = 500;

export class RunCues {
  private seen = new Map<string, string>();

  changed(ev: Pick<LiveEvent, 'type'> & Record<string, unknown>): boolean {
    const run = String(ev.run_id ?? '');
    if (!run) return false;
    const ov = ev.overview as { state?: string; hold?: unknown; attention?: unknown[] } | null | undefined;
    const now = [ev.status, ov?.state ?? '', !!ov?.hold, !!(ev.waiting_approval || ov?.attention?.length)].join('|');
    if (this.seen.get(run) === now) return false;
    this.seen.delete(run);
    // An ended run sends nothing more; a held one may resume.
    if (!TERMINAL.has(String(ev.status)) || ov?.hold) this.seen.set(run, now);
    if (this.seen.size > KEEP) this.seen.delete(this.seen.keys().next().value!);
    return true;
  }
}
