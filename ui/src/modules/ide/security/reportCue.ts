// A scan, a review or the settings changed in another window: the Security page owes one
// background read. It stays owed while an action of this window runs and after a failed read.

export class ReportCue {
  owed = false;

  /** `poll` runs the page's poller now; `read` reads the whole report and throws when it fails. */
  private readonly poll: () => void;
  private readonly read: (signal: AbortSignal) => Promise<void>;
  constructor(poll: () => void, read: (signal: AbortSignal) => Promise<void>) { this.poll = poll; this.read = read; }

  mark(): void {
    this.owed = true;
    this.poll();
  }

  /** An action of this window ended. */
  settled(): void {
    if (this.owed) this.poll();
  }

  /** The poller's turn. False: the read failed and is still owed (the poller waits longer). */
  async take(signal: AbortSignal): Promise<boolean> {
    this.owed = false;
    try {
      await this.read(signal);
      return true;
    } catch {
      this.owed = true;
      return false;
    }
  }
}
