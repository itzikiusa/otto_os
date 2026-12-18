import { safeJsonParse } from '../../../lib/safeJson.ts';
// The open project's runs for the Services list: one `GET /ide/runs/events` stream while
// the list is on screen. The daemon pushes the list when a run starts, starts stopping or
// ends, so nothing polls.

import { loadErrorText } from '../../../lib/loadError';
import { streamIdeSse, type IdeRunState } from '../store/ideTypes';

class IdeServicesLive {
  /** Newest first, without output. */
  runs = $state.raw<IdeRunState[]>([]);
  loading = $state(false);
  error = $state<string | null>(null);
  private ctl: AbortController | null = null;
  private query = '';

  /** Follow the runs of the project `query` names (`ide.targetQuery()`); idempotent. */
  connect(query: string): void {
    if (this.ctl && this.query === query) return;
    this.disconnect();
    if (this.query !== query) this.runs = [];
    this.query = query;
    const ctl = new AbortController();
    this.ctl = ctl;
    this.loading = true;
    this.error = null;
    const failed = (why: string): void => {
      if (ctl.signal.aborted) return;
      this.ctl = null;
      this.loading = false;
      this.error = why;
    };
    void streamIdeSse(`/ide/runs/events?${query}`, {}, ctl.signal, (raw) => {
      try {
        const parsed = safeJsonParse<{ runs?: IdeRunState[] } | null>(raw, null); if (parsed) this.runs = parsed.runs ?? [];
        this.loading = false;
      } catch { /* keepalive */ }
    }).then(() => failed('The daemon stopped sending run states.'), (e) => failed(loadErrorText(e)));
  }

  disconnect(): void {
    this.ctl?.abort();
    this.ctl = null;
    this.loading = false;
  }

  retry(): void {
    const q = this.query;
    this.disconnect();
    this.connect(q);
  }

  /** A Stop answer, shown until the next frame; never over a frame that already says it ended. */
  patch(run: IdeRunState): void {
    this.runs = this.runs.map((r) => (r.id === run.id && r.status === 'running' ? { ...r, status: run.status, stopping: run.stopping, exit_code: run.exit_code } : r));
  }
}

export const ideServicesLive = new IdeServicesLive();
