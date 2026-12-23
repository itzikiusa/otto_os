// Which `review_changed` events matter to one open review surface (the PR
// Review tab, the Files overlay, the local review panel).
//
// An event carries only a review id. The id on screen is re-read. An id this
// surface doesn't know may be a run someone just started for the same pull
// request or folder (another window, an agent, a schedule), so the surface asks
// the daemon once: if the run belongs here it is shown, else the id is
// remembered and its later events cost nothing.
import { QuietRefresh } from '../../lib/quietRefresh';

const MAX_FOREIGN = 500;

export interface ReviewFollowHost {
  /** The review on screen. */
  current: () => string | null;
  /** Re-read quietly and show what changed. `unknown`: a run this surface may
   *  not have is asked about. Resolves to the ids that belong here, or null
   *  when the read was dropped (a throw counts as dropped too). */
  reread: (unknown: boolean) => Promise<readonly string[] | null>;
  /** Off while hidden or while an action is being saved; then `resume()`. */
  ready: () => boolean;
}

export class ReviewFollow {
  private readonly host: ReviewFollowHost;
  private readonly refresh: QuietRefresh;
  private readonly foreign = new Set<string>();
  private asked = new Set<string>();
  private missed = false;

  constructor(host: ReviewFollowHost, gapMs = 400) {
    this.host = host;
    this.refresh = new QuietRefresh(() => this.run(), host.ready, gapMs);
  }

  event(id: string): void {
    if (id !== this.host.current()) {
      if (this.foreign.has(id)) return;
      this.asked.add(id);
    }
    this.refresh.request();
  }

  /** Something about the shown review changed. */
  again(): void {
    this.refresh.request();
  }

  /** Events may have been lost: a run may have started or ended unseen. */
  resync(): void {
    this.missed = true;
    this.refresh.request();
  }

  /** Another pull request or repository is open now. */
  reset(): void {
    this.foreign.clear();
    this.asked.clear();
    this.missed = false;
  }

  resume(): void {
    this.refresh.resume();
  }

  stop(): void {
    this.refresh.stop();
  }

  private async run(): Promise<void> {
    const asked = this.asked;
    const missed = this.missed;
    this.asked = new Set();
    this.missed = false;
    let mine: readonly string[] | null = null;
    try {
      mine = await this.host.reread(missed || asked.size > 0);
    } finally {
      if (mine) {
        for (const id of asked) if (!mine.includes(id)) this.foreign.add(id);
        for (const id of this.foreign) {
          if (this.foreign.size <= MAX_FOREIGN) break;
          this.foreign.delete(id);
        }
      } else {
        // Not answered: the next event asks again.
        for (const id of asked) this.asked.add(id);
        this.missed ||= missed;
      }
    }
  }
}
