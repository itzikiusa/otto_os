// SQS queue-attribute coalescer + prioritized fan-out with per-queue error
// tracking and teardown cancellation.

import type { SqsQueueAttributesResp } from '../../lib/api/types';

export interface SqsAttrFetcher {
  fetch: (accountId: string, url: string, region: string) => Promise<SqsQueueAttributesResp>;
  onCommit: (batch: Record<string, SqsQueueAttributesResp>) => void;
  onStatusChange: (url: string, state: { loading: boolean; error: string }) => void;
  formatError: (err: unknown) => string;
}

export const SQS_ATTR_FRESH_MS = 15_000;
const SQS_ATTR_FLUSH = 8;

export class SqsAttrManager {
  private inFlight = new Map<string, Promise<SqsQueueAttributesResp | null>>();
  private batched = new Set<string>();
  private queued = new Map<string, SqsQueueAttributesResp>();
  private fetchedAt = new Map<string, number>();
  private generation = 0;
  private disposed = false;

  constructor(private readonly deps: SqsAttrFetcher) {}

  private key(accountId: string, region: string, url: string): string {
    return `${accountId}:${region}:${url}`;
  }

  /** Cancel any running fan-out (on region switch, reload, or unmount). */
  cancel(): void {
    this.generation += 1;
    this.queued.clear();
  }

  dispose(): void {
    this.disposed = true;
    this.generation += 1;
    this.queued.clear();
    this.inFlight.clear();
    this.batched.clear();
  }

  /** Coalesced fetch for one queue (selection, explicit retry, or post-mutation).
   *  Preserves any existing attributes on error and reports per-queue error state. */
  loadOne(
    accountId: string,
    url: string,
    region: string,
    opts: { force?: boolean; commitImmediately?: boolean; afterWrite?: boolean } = {},
  ): Promise<SqsQueueAttributesResp | null> {
    if (this.disposed) return Promise.resolve(null);
    const k = this.key(accountId, region, url);
    const existing = this.inFlight.get(k);
    if (existing) {
      // A pre-write read cannot refresh the count after a send, delete or purge.
      if (opts.afterWrite) return existing.then(() => this.loadOne(accountId, url, region, { force: true }));
      if (opts.commitImmediately === false) {
        // The prior batch no longer owns this response. Adopt it only if
        // this batch still needs it and no newer read has started.
        const gen = this.generation;
        return existing.then((res) => {
          if (res && gen === this.generation && !this.inFlight.has(k)) this.queued.set(k, res);
          return res;
        });
      }
      // A selection may join a batched request whose owner later cancels.
      return existing.then((res) => {
        if (res && !this.disposed) {
          this.deps.onCommit({ [url]: res });
          this.fetchedAt.set(k, Date.now());
        }
        return res;
      });
    }
    if (!opts.force) {
      const last = this.fetchedAt.get(k);
      if (last !== undefined && Date.now() - last < SQS_ATTR_FRESH_MS) {
        return Promise.resolve(null);
      }
    }
    this.queued.delete(k); // A newer read supersedes any unflushed value.
    this.deps.onStatusChange(url, { loading: true, error: '' });
    const gen = this.generation;
    const p = this.deps
      .fetch(accountId, url, region)
      .then((res) => {
        if (this.disposed) return null;
        if (opts.commitImmediately !== false) {
          this.fetchedAt.set(k, Date.now());
          this.deps.onCommit({ [url]: res });
        } else if (gen === this.generation) this.queued.set(k, res);
        this.deps.onStatusChange(url, { loading: false, error: '' });
        return res;
      })
      .catch((err) => {
        if (!this.disposed) {
          this.deps.onStatusChange(url, { loading: false, error: this.deps.formatError(err) });
        }
        return null;
      })
      .finally(() => {
        if (this.inFlight.get(k) === p) {
          this.inFlight.delete(k);
          this.batched.delete(k);
        }
      });
    if (opts.commitImmediately === false) this.batched.add(k);
    this.inFlight.set(k, p);
    return p;
  }

  /** Prioritize selected + visible queues, skip fresh/in-flight queues unless
   *  `force`, cap concurrency to 2, and stop immediately on cancel/teardown. */
  async fanOut(
    accountId: string,
    prioritizedUrls: readonly string[],
    region: string,
    opts: { force?: boolean; limit?: number } = {},
  ): Promise<void> {
    this.cancel();
    const gen = this.generation;
    const limit = opts.limit ?? 24;
    const seen = new Set<string>();
    const queue: string[] = [];
    for (const url of prioritizedUrls) {
      if (queue.length >= limit) break;
      if (seen.has(url)) continue;
      seen.add(url);
      const k = this.key(accountId, region, url);
      if (this.inFlight.has(k) && !this.batched.has(k)) continue;
      if (!opts.force) {
        const last = this.fetchedAt.get(k);
        if (last !== undefined && Date.now() - last < SQS_ATTR_FRESH_MS) continue;
      }
      queue.push(url);
    }
    if (queue.length === 0) return;

    const live = (): boolean => !this.disposed && gen === this.generation;
    let batch: Record<string, SqsQueueAttributesResp> = {};
    const flush = (): void => {
      if (!live()) return;
      for (const url of Object.keys(batch)) {
        const k = this.key(accountId, region, url);
        if (this.queued.get(k) !== batch[url]) delete batch[url];
        else this.queued.delete(k);
      }
      if (Object.keys(batch).length > 0) {
        this.deps.onCommit(batch);
        for (const url of Object.keys(batch)) this.fetchedAt.set(this.key(accountId, region, url), Date.now());
      }
      batch = {};
    };
    const worker = async (): Promise<void> => {
      for (let url = queue.shift(); url !== undefined && live(); url = queue.shift()) {
        const res = await this.loadOne(accountId, url, region, {
          force: opts.force,
          commitImmediately: false,
        });
        if (res && live()) {
          batch[url] = res;
          if (Object.keys(batch).length >= SQS_ATTR_FLUSH) flush();
        }
      }
    };
    await Promise.all([worker(), worker()]);
    flush();
  }
}
