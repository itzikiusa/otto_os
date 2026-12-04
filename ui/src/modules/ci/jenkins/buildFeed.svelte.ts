// One log poller per build (design §6), shared by every view of that build
// in this window (acquire / release are reference-counted): progressiveText
// from the last offset every 1 s while the page is visible, every 5 s while
// it is hidden (lib/poll's pollWhileVisible: no overlapping requests,
// backoff on failures), stopping for good once Jenkins says the log is
// complete or the last viewer releases it. Only the last LOG_KEEP lines are
// kept.
import { jenkinsExtApi } from './jenkinsExtApi';
import { pollWhileVisible, type Poller } from '../../../lib/poll';
import { loadErrorText } from '../../../lib/loadError';
import { appendLog, emptyLog, stripAnsi, type LogBuf } from './jenkinsModel';

export class BuildFeed {
  readonly buf: LogBuf = emptyLog();
  /** Bumped only when log content changes (or first load completes). */
  version = $state(0);
  /** The log can still grow. */
  more = $state(true);
  loaded = $state(false);
  /** The first read began at the log's tail: earlier lines were never read. */
  truncated = $state(false);
  error = $state('');
  private offset = 0;
  private poller: Poller | null = null;
  refs = 0;

  constructor(
    readonly controller: string,
    readonly job: string,
    readonly number: number,
  ) {}

  start(): void {
    if (this.poller || !this.more) return;
    this.poller = pollWhileVisible((signal) => this.tick(signal), { ms: 1000, hidden: 5000, jitter: 0 });
  }

  /** Retry after a failure now instead of after the backoff. */
  retry(): void {
    if (this.poller) this.poller.now();
    else this.start();
  }

  stop(): void {
    this.poller?.stop();
    this.poller = null;
  }

  private async tick(signal: AbortSignal): Promise<boolean> {
    let changed = !this.loaded;
    try {
      const chunk = await jenkinsExtApi.log(this.controller, this.job, this.number, this.offset, signal);
      if (chunk.dropped_lines > 0) {
        this.buf.dropped += chunk.dropped_lines;
        changed = true;
      }
      if (chunk.omitted_bytes && chunk.omitted_bytes > 0) {
        this.buf.omittedBytes += chunk.omitted_bytes;
        changed = true;
      }
      if (chunk.truncated) this.truncated = true;
      if (chunk.text.length > 0) {
        // Strip ANSI escape codes ONCE on ingest instead of on every VirtualList render.
        appendLog(this.buf, stripAnsi(chunk.text));
        changed = true;
      }
      this.offset = chunk.next_offset;
      this.more = chunk.more;
      this.error = '';
      if (!this.more) this.stop();
      return true;
    } catch (e) {
      if (signal.aborted) return true;
      this.error = loadErrorText(e);
      return false;
    } finally {
      this.loaded = true;
      if (changed) this.version++;
    }
  }
}

const feeds = new Map<string, BuildFeed>();

export function acquireFeed(controller: string, job: string, number: number): BuildFeed {
  const key = `${controller}|${job}|${number}`;
  let f = feeds.get(key);
  if (!f) {
    f = new BuildFeed(controller, job, number);
    feeds.set(key, f);
  }
  f.refs++;
  f.start();
  return f;
}

export function releaseFeed(f: BuildFeed): void {
  if (--f.refs > 0) return;
  f.stop();
  feeds.delete(`${f.controller}|${f.job}|${f.number}`);
}
