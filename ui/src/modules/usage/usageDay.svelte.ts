// The day picked in the chart, read from the daemon (`?day=`): features and
// sessions are not in the window's own summary. The rest shows at once from
// `dayOfWindow`, so a click never waits for this.
import { api } from '../../lib/api/client';
import { loadErrorText } from '../../lib/loadError';
import type { UsageSummary } from '../../lib/api/usage.svelte';

class UsageDay {
  /** The answer and the query it answers: another day or scope is another query. */
  private got = $state.raw<{ query: string; summary: UsageSummary } | null>(null);
  private failed = $state.raw<{ query: string; error: string } | null>(null);

  summary(query: string): UsageSummary | null {
    return this.got?.query === query ? this.got.summary : null;
  }
  error(query: string): string {
    return this.failed?.query === query ? this.failed.error : '';
  }

  /** Read one day; the caller aborts when it stops being the one shown. */
  async load(query: string, signal: AbortSignal): Promise<void> {
    this.failed = null;
    try {
      const summary = await api.get<UsageSummary>(`/usage/summary?${query}`, signal, { noDedupe: true });
      if (signal.aborted) return;
      // A daemon from before `?day=` ignores it and answers for the window.
      if (summary.days !== 1) throw new Error('Update Otto’s daemon to see a single day by feature and session.');
      this.got = { query, summary };
    } catch (e) {
      if (!signal.aborted) this.failed = { query, error: loadErrorText(e) };
    }
  }

  reset(): void {
    this.got = this.failed = null;
  }
}

export const usageDay = new UsageDay();
if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', () => usageDay.reset());
