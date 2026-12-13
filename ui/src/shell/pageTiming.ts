// Include the wait for lazy imports while the previous page is visible.
// The initial page is measured from the document's navigation start.
let routeStarted = 0;

export function timedRoute<T>(prepare: (parts: readonly string[]) => T) {
  return (parts: readonly string[]) => {
    routeStarted = performance.now();
    return prepare(parts);
  };
}

export function watchPageReady(key: string) {
  const stop = new AbortController();
  const start = routeStarted;
  void import('./pagePerformance').then(m => {
    if (!stop.signal.aborted) m.measureReady(key, start, stop.signal);
  }).catch(() => {});
  return () => stop.abort();
}
