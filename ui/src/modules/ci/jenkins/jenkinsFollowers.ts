// Owner-scoped abortable pollers for Jenkins queued builds and rebuild/replay
// build correlation, plus a cleanup-safe timer bag (items 6, 9, 10, 12, 13, 14).
import { isAbortError } from '../../../lib/api/client';
import { pollWhileVisible, type Poller } from '../../../lib/poll';
import { pagePollWhileVisible } from '../../../lib/pagePoll.svelte';
import type { JenkinsQueueState } from '../../../lib/api/types';
import { jenkinsExtApi } from './jenkinsExtApi';
import { isRebuildCauseFor } from './jenkinsModel';

export const QUEUE_FOLLOW_MAX_MS = 10 * 60_000;
export const CORRELATE_MAX_MS = 30_000;

export interface ScopedQueue {
  controllerId: string;
  job: string;
  queueId: number;
  state: JenkinsQueueState;
  timedOut?: boolean;
}

export class TimerBag {
  private readonly timers = new Set<ReturnType<typeof setTimeout>>();

  schedule(fn: () => void, ms: number): void {
    const t = setTimeout(() => {
      this.timers.delete(t);
      fn();
    }, ms);
    this.timers.add(t);
  }

  clear(): void {
    for (const t of this.timers) clearTimeout(t);
    this.timers.clear();
  }
}

/** Each read resolves `false` when it failed. */
export interface ConsoleLiveParts {
  strip: (signal: AbortSignal) => Promise<unknown>;
  pins: () => Promise<unknown>;
  /** The open job's build list. */
  builds: () => Promise<unknown>;
  /** The job tree. */
  tree: () => Promise<unknown>;
}

/** The open console's one timer, while its page and window show: the strip
 *  every 15 s, the open job's builds every 30 s, pins and the tree every
 *  minute. Builds start on a push, from another person or window, and Jenkins
 *  tells nobody. Back on the page, whatever is overdue is read at once.
 *  A failed strip (Jenkins is down) slows the timer itself; another part that
 *  fails (no permission on one job) slows only that part, up to 8 times. */
export function startConsoleLive(parts: ConsoleLiveParts, isActive: () => boolean): Poller {
  const at = { pins: Date.now(), builds: Date.now(), tree: Date.now() };
  const failures = { pins: 0, builds: 0, tree: 0 };
  const read = async (part: keyof typeof at, ms: number): Promise<void> => {
    const wait = ms * Math.min(2 ** failures[part], 8);
    if (Date.now() - at[part] < wait * 0.85) return; // under the poller's jitter
    at[part] = Date.now();
    const ok = await parts[part]();
    failures[part] = ok === false ? failures[part] + 1 : 0;
  };
  return pagePollWhileVisible(
    (signal) =>
      Promise.all([
        parts.strip(signal),
        read('pins', 60_000),
        read('builds', 30_000),
        read('tree', 60_000),
      ]).then(([strip]) => strip !== false),
    { ms: 15_000, immediate: false },
    isActive,
  );
}

export interface QueueFollowHandlers {
  isActive: () => boolean;
  onUpdate: (state: JenkinsQueueState, first: boolean) => void;
  onBuild: (buildNumber: number) => Promise<void>;
  onCancelled: () => void;
  onTimeout: () => void;
  onError: (err: unknown) => void;
}

/** Start an abortable, visibility-aware poller for a Jenkins queue item with
 *  a finite wall-clock deadline. Call the returned `stop()` on unmount/switch. */
export function startQueueFollow(
  controllerId: string,
  queueId: number,
  handlers: QueueFollowHandlers,
): Poller {
  const deadline = Date.now() + QUEUE_FOLLOW_MAX_MS;
  let announced = false;
  let poller: Poller | null = null;
  const stop = () => {
    poller?.stop();
    poller = null;
  };
  poller = pollWhileVisible(
    async (signal) => {
      if (!handlers.isActive()) {
        stop();
        return true;
      }
      if (Date.now() >= deadline) {
        stop();
        handlers.onTimeout();
        return true;
      }
      try {
        const q = await jenkinsExtApi.queueItem(controllerId, queueId, signal);
        if (signal.aborted || !handlers.isActive()) {
          stop();
          return true;
        }
        if (q.cancelled) {
          stop();
          handlers.onCancelled();
          return true;
        }
        if (q.build_number !== undefined) {
          stop();
          await handlers.onBuild(q.build_number);
          return true;
        }
        const first = !announced;
        announced = true;
        handlers.onUpdate(q, first);
        return true;
      } catch (e) {
        if (signal.aborted || isAbortError(e)) return true;
        stop();
        if (handlers.isActive()) handlers.onError(e);
        return true;
      }
    },
    { ms: 1000, hidden: 5000, jitter: 0, immediate: true },
  );
  return poller;
}

export interface CorrelateOptions {
  controllerId: string;
  job: string;
  sourceNumber: number;
  minNumber: number;
  kind: 'rebuild' | 'replay';
  isActive: () => boolean;
  onBuild: (buildNumber: number) => Promise<void>;
  onQueue: (queueId: number) => void;
  onTimeout: () => void;
}

/** Compact single-request correlation poller for Rebuild / accepted Replay
 *  under a wall-clock deadline — never fetches full `/build` pages for
 *  unrelated candidate runs and rejects prefix matches like `#123` for `#12`. */
export function startBuildCorrelate(opts: CorrelateOptions): Poller {
  const deadline = Date.now() + CORRELATE_MAX_MS;
  let poller: Poller | null = null;
  const stop = () => {
    poller?.stop();
    poller = null;
  };
  poller = pollWhileVisible(
    async (signal) => {
      if (!opts.isActive()) {
        stop();
        return true;
      }
      if (Date.now() >= deadline) {
        stop();
        opts.onTimeout();
        return true;
      }
      try {
        if (opts.kind === 'replay') {
          const rf = await jenkinsExtApi
            .replayFollow(opts.controllerId, opts.job, opts.sourceNumber, opts.minNumber, signal)
            .catch(() => null);
          if (signal.aborted || !opts.isActive()) {
            stop();
            return true;
          }
          if (rf?.number !== undefined) {
            stop();
            await opts.onBuild(rf.number);
            return true;
          }
          if (rf?.queue_id !== undefined) {
            stop();
            opts.onQueue(rf.queue_id);
            return true;
          }
        }
        const jv = await jenkinsExtApi.jobBuildCauses(opts.controllerId, opts.job, 15, signal);
        if (signal.aborted || !opts.isActive()) {
          stop();
          return true;
        }
        const match = (jv.build_causes ?? [])
          .filter((b) => b.number >= opts.minNumber)
          .sort((a, b) => a.number - b.number)
          .find((b) => isRebuildCauseFor(b.causes, opts.sourceNumber, opts.kind));
        if (match) {
          stop();
          await opts.onBuild(match.number);
          return true;
        }
        return true;
      } catch (e) {
        if (signal.aborted || isAbortError(e)) return true;
        return false;
      }
    },
    { ms: 1000, hidden: 5000, jitter: 0, immediate: false },
  );
  return poller;
}
