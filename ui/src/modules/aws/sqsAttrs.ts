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
  }

  dispose(): void {
    this.disposed = true;
    this.generation += 1;
    this.inFlight.clear();
  }

  /** Coalesced fetch for one queue (selection, explicit retry, or post-mutation).
   *  Preserves any existing attributes on error and reports per-queue error state. */
  loadOne(
    accountId: string,
    url: string,
    region: string,
    opts: { force?: boolean; commitImmediately?: boolean } = {},
  ): Promise<SqsQueueAttributesResp | null> {
    if (this.disposed) return Promise.resolve(null);
    const k = this.key(accountId, region, url);
    const existing = this.inFlight.get(k);
    if (existing) return existing;
    if (!opts.force) {
      const last = this.fetchedAt.get(k);
      if (last !== undefined && Date.now() - last < SQS_ATTR_FRESH_MS) {
        return Promise.resolve(null);
      }
    }
    this.deps.onStatusChange(url, { loading: true, error: '' });
    const p = this.deps
      .fetch(accountId, url, region)
      .then((res) => {
        if (this.disposed) return null;
        this.fetchedAt.set(k, Date.now());
        if (opts.commitImmediately !== false) {
          this.deps.onCommit({ [url]: res });
        }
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
        if (this.inFlight.get(k) === p) this.inFlight.delete(k);
      });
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
    const gen = ++this.generation;
    const limit = opts.limit ?? 24;
    const seen = new Set<string>();
    const queue: string[] = [];
    for (const url of prioritizedUrls) {
      if (queue.length >= limit) break;
      if (seen.has(url)) continue;
      seen.add(url);
      const k = this.key(accountId, region, url);
      if (this.inFlight.has(k)) continue;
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
      if (live() && Object.keys(batch).length > 0) {
        this.deps.onCommit(batch);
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
