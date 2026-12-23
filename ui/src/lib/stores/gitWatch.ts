// Keeps the daemon's file watchers armed for the repos on screen, and loads a
// status the first time a view asks for one.
//
// The daemon stops watching a repo nobody asked about for 15 minutes
// (crates/otto-git/src/watch.rs IDLE_TTL). A quiet tab or thread row then never
// hears of the next change. One slow, visible-only poll asks for the status of
// every repo on screen before that; a repo that went longer without one (the
// window slept) is treated as changed, because its events are gone.

import { pollWhileVisible, type Poller } from '../poll';

/** Tick cadence. poll.ts stretches it ×4 for a visible but unfocused window. */
export const KEEP_ALIVE_MS = 3 * 60_000;
/** A repo asked about more recently than this is skipped by a tick. */
export const KEEP_ALIVE_MIN_AGE_MS = 5 * 60_000;
/** Past this the daemon's watcher may be gone (IDLE_TTL is 15 minutes). */
export const WATCH_LAPSED_MS = 14 * 60_000;
/** Status reads this module runs at once. */
const READ_LIMIT = 2;

export interface GitWatchHost {
  /** Repos on screen now. */
  shown(): string[];
  /** Milliseconds since the last status request for `repoId` (Infinity: never). */
  age(repoId: string): number;
  read(repoId: string): Promise<void>;
  /** Assume anything changed in these repos. */
  missed(repoIds: string[]): void;
}

export class GitWatch {
  private readonly host: GitWatchHost;
  private poller: Poller | null = null;
  private queue = new Set<string>();
  private running = 0;

  constructor(host: GitWatchHost) {
    this.host = host;
  }

  /** Something shows a repo: start the keep-alive (once per window). */
  start(): void {
    this.poller ??= pollWhileVisible(() => this.tick(), { ms: KEEP_ALIVE_MS, immediate: false, lane: 'bg' });
  }

  /** A view started showing `repoId`. `load` also reads a status never read. */
  want(repoId: string, load: boolean): void {
    this.start();
    const age = this.host.age(repoId);
    if (age === Infinity) {
      if (load) this.enqueue(repoId);
    } else if (age >= WATCH_LAPSED_MS) this.host.missed([repoId]);
  }

  private tick(): void {
    const lapsed: string[] = [];
    for (const id of this.host.shown()) {
      const age = this.host.age(id);
      if (age === Infinity || age < KEEP_ALIVE_MIN_AGE_MS) continue;
      if (age >= WATCH_LAPSED_MS) lapsed.push(id);
      else this.enqueue(id);
    }
    if (lapsed.length) this.host.missed(lapsed);
  }

  private enqueue(repoId: string): void {
    this.queue.add(repoId);
    this.drain();
  }

  private drain(): void {
    while (this.running < READ_LIMIT && this.queue.size) {
      const id = this.queue.values().next().value!;
      this.queue.delete(id);
      if (!this.host.shown().includes(id)) continue; // scrolled away meanwhile
      this.running++;
      void this.host.read(id).catch(() => {}).finally(() => {
        this.running--;
        this.drain();
      });
    }
  }
}
