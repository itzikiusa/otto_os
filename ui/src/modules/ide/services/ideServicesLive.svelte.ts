import { safeJsonParse } from '../../../lib/safeJson.ts';
// The open project's runs, from every window: one `GET /ide/runs/events` stream while a
// panel that lists them (Services, Run) is on screen. The daemon pushes the list when a run
// starts, starts stopping or ends, so nothing polls. A dropped stream is opened again with a
// growing wait; the first frame is the whole list, so nothing that happened meanwhile is lost.

import { loadErrorText } from '../../../lib/loadError';
import { streamIdeSse, type IdeRunState } from '../store/ideTypes';

const RETRY_MS = 1_000;
const RETRY_MAX_MS = 30_000;

class IdeServicesLive {
  /** Newest first, without output. */
  runs = $state.raw<IdeRunState[]>([]);
  loading = $state(false);
  error = $state<string | null>(null);
  private ctl: AbortController | null = null;
  private query = '';
  /** The list of `query` arrived at least once: a reconnect shows no loading state. */
  private got = false;
  private drops = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private followers = 0;

  /** Follow the runs of the project `query` names (`ide.targetQuery()`) until the returned
   *  function is called; panels on screen together share the stream. */
  follow(query: string): () => void {
    this.followers += 1;
    this.connect(query);
    let on = true;
    return () => {
      if (!on) return;
      on = false;
      this.followers -= 1;
      if (this.followers === 0) this.disconnect();
    };
  }

  private connect(query: string): void {
    if (this.ctl && this.query === query) return;
    this.disconnect();
    if (this.query !== query) { this.runs = []; this.got = false; this.error = null; this.drops = 0; }
    this.query = query;
    const ctl = new AbortController();
    this.ctl = ctl;
    this.loading = !this.got;
    const failed = (why: string): void => {
      if (ctl.signal.aborted) return;
      this.ctl = null;
      this.loading = false;
      this.drops += 1;
      if (this.drops > 1 || !this.got) this.error = why;
      this.timer = setTimeout(() => this.connect(query), Math.min(RETRY_MAX_MS, RETRY_MS * 2 ** (this.drops - 1)));
    };
    void streamIdeSse(`/ide/runs/events?${query}`, {}, ctl.signal, (raw) => {
      if (ctl.signal.aborted) return;
      const parsed = safeJsonParse<{ runs?: IdeRunState[] } | null>(raw, null);
      if (!parsed) return; // keepalive
      this.runs = parsed.runs ?? [];
      this.got = true;
      this.drops = 0;
      this.loading = false;
      this.error = null;
    }).then(() => failed('The daemon stopped sending run states.'), (e) => failed(loadErrorText(e)));
  }

  private disconnect(): void {
    clearTimeout(this.timer);
    this.ctl?.abort();
    this.ctl = null;
    this.loading = false;
  }

  retry(): void {
    if (this.followers === 0) return;
    this.disconnect();
    this.connect(this.query);
  }

  /** A Stop answer, shown until the next frame; never over a frame that already says it ended. */
  patch(run: IdeRunState): void {
    this.runs = this.runs.map((r) => (r.id === run.id && r.status === 'running' ? { ...r, status: run.status, stopping: run.stopping, exit_code: run.exit_code } : r));
  }
}

export const ideServicesLive = new IdeServicesLive();
