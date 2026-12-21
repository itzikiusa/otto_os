import type { EventsViewMemorySample } from './api/types/events';
import { pollWhileVisible } from './poll';

/** One sampler per live socket. A WebView without heap measurements must
 * leave a gap in the chart instead of reporting a made-up constant. */
export function startViewMemorySamples(
  fallback: 'main' | 'otto-tray',
  send: (sample: EventsViewMemorySample) => void,
): () => void {
  const perf = typeof performance === 'undefined'
    ? undefined
    : performance as Performance & { memory?: { usedJSHeapSize?: number } };
  if (!perf?.memory) return () => {};
  const label = (window as { __OTTO_DESKTOP__?: { metadata?: { currentWebview?: { label?: string } } } })
    .__OTTO_DESKTOP__?.metadata?.currentWebview?.label || fallback;
  const poller = pollWhileVisible(() => {
    const bytes = perf.memory?.usedJSHeapSize;
    if (typeof bytes !== 'number' || !Number.isFinite(bytes) || bytes < 0) return;
    // Omit query values and document/session identifiers from diagnostics.
    const path = location.hash.slice(1) || (fallback === 'otto-tray' ? '/tray' : location.pathname);
    const module = /^\/?([a-z][a-z0-9_-]{0,47})(?=[/?#]|$)/i.exec(path)?.[1];
    send({ type: 'view_memory_sample', view_id: label, route: module ? '/' + module : '/', rss_mb: Number((bytes / 1048576).toFixed(2)) });
  }, { ms: 60_000 });
  return () => poller.stop();
}
