// Reactive store for the Jenkins queue & agents strip/popover (item 8):
// Polls lightweight count projections while the popover is closed and fetches
// paged detail inventories on demand when the popover opens.
import { isAbortError } from '../../../lib/api/client';
import { loadErrorText } from '../../../lib/loadError';
import { jenkinsExtApi } from './jenkinsExtApi';
import type { JenkinsStatusExt } from '../../../lib/api/types';

const PAGE_SIZE = 100;
/** The daemon clamps `queue_limit` / `agent_limit` to this. */
const MAX_PAGE = 500;

export class JenkinsStatusStore {
  status = $state.raw<JenkinsStatusExt | null>(null);
  loading = $state(false);
  loadingMore = $state(false);
  error = $state('');
  /** Settles when the first read after `reset` has answered (the landing rule waits for it). */
  firstRead: Promise<void> = Promise.resolve();
  private settleFirst: (() => void) | null = null;

  private revision = 0;
  private detailRevision = 0;

  get queueCount(): number {
    return this.status ? (this.status.queue_count ?? this.status.queue.length) : 0;
  }

  get agentsTotal(): number {
    return this.status ? (this.status.agents_total ?? this.status.agents.agents.length) : 0;
  }

  get agentsOnline(): number {
    return this.status
      ? (this.status.agents_online ?? this.status.agents.agents.filter((a) => !a.offline).length)
      : 0;
  }

  reset(): void {
    this.revision++;
    this.settleFirst?.();
    this.status = null;
    this.loading = false;
    this.loadingMore = false;
    this.error = '';
    this.firstRead = new Promise((r) => (this.settleFirst = r));
  }

  async load(ctrlId: string, detailed: boolean, isCurrent: () => boolean, signal?: AbortSignal): Promise<void> {
    const rev = ++this.revision;
    if (detailed) {
      this.detailRevision = rev;
      this.loading = true;
    }
    try {
      // A detailed refresh re-reads as many rows as "More" has loaded, so the
      // popover's 15 s refresh doesn't drop them back to the first page.
      const prev = this.status && !this.status.summary_only ? this.status : null;
      const limit = (n: number) => Math.min(MAX_PAGE, Math.max(PAGE_SIZE, n));
      const s = detailed
        ? await jenkinsExtApi.statusDetails(ctrlId, {
            queue_limit: limit(prev?.queue.length ?? 0),
            agent_limit: limit(prev?.agents.agents.length ?? 0),
            signal,
          })
        : await jenkinsExtApi.statusSummary(ctrlId, signal);
      if (rev !== this.revision || !isCurrent() || signal?.aborted) return;
      if (!detailed && this.status && !this.status.summary_only) {
        this.status = {
          ...this.status,
          queue_count: s.queue_count ?? s.queue.length,
          waiting_input: s.waiting_input,
          agents_online: s.agents_online ?? s.agents.agents.filter((a) => !a.offline).length,
          agents_total: s.agents_total ?? s.agents.agents.length,
          agents: {
            ...this.status.agents,
            busy_executors: s.agents.busy_executors,
            total_executors: s.agents.total_executors,
          },
        };
      } else {
        this.status = s;
      }
      this.error = '';
    } catch (e) {
      if (rev === this.revision && isCurrent() && !signal?.aborted && !isAbortError(e)) {
        this.error = loadErrorText(e);
      }
    } finally {
      if (detailed && rev === this.detailRevision && isCurrent()) this.loading = false;
      if (rev === this.revision && isCurrent()) {
        this.settleFirst?.();
        this.settleFirst = null;
      }
    }
  }

  async loadMore(ctrlId: string, which: 'queue' | 'agents', isCurrent: () => boolean): Promise<void> {
    if (!this.status || this.loadingMore) return;
    const rev = this.revision;
    this.loadingMore = true;
    try {
      const next =
        which === 'queue'
          ? await jenkinsExtApi.statusDetails(ctrlId, {
              queue_offset: this.status.queue.length,
              queue_limit: PAGE_SIZE,
              agent_limit: 1,
            })
          : await jenkinsExtApi.statusDetails(ctrlId, {
              queue_limit: 1,
              agent_offset: this.status.agents.agents.length,
              agent_limit: PAGE_SIZE,
            });
      if (rev !== this.revision || !isCurrent() || !this.status) return;
      if (which === 'queue') {
        const seen = new Set(this.status.queue.map((q) => q.id));
        this.status = {
          ...this.status,
          queue: [...this.status.queue, ...next.queue.filter((q) => !seen.has(q.id))],
          queue_count: next.queue_count ?? this.status.queue_count,
          queue_has_more: next.queue_has_more,
        };
      } else {
        const seen = new Set(this.status.agents.agents.map((a) => a.name));
        this.status = {
          ...this.status,
          agents: {
            ...next.agents,
            agents: [...this.status.agents.agents, ...next.agents.agents.filter((a) => !seen.has(a.name))],
          },
          agents_online: next.agents_online ?? this.status.agents_online,
          agents_total: next.agents_total ?? this.status.agents_total,
          agents_has_more: next.agents_has_more,
        };
      }
    } catch (e) {
      if (rev === this.revision && isCurrent()) this.error = loadErrorText(e);
    } finally {
      if (isCurrent()) this.loadingMore = false;
    }
  }
}
