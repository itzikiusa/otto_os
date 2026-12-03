// Owner-scoped abortable pollers for Jenkins queued builds and rebuild/replay
// build correlation, plus a cleanup-safe timer bag (items 6, 9, 10, 12, 13, 14).
import { isAbortError } from '../../../lib/api/client';
import { pollWhileVisible, type Poller } from '../../../lib/poll';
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
