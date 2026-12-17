// Coalesces concurrent / rapid Overview metrics polls per cluster in the WebView.
import { api } from '../../lib/api/client';
import type { ClusterMetrics, Id } from '../../lib/api/types';

const inFlight = new Map<Id, Promise<ClusterMetrics>>();

/** Fetch cluster metrics, sharing any already in-flight request for `clusterId`. */
export function fetchClusterMetricsShared(
  clusterId: Id,
  signal?: AbortSignal,
): Promise<ClusterMetrics> {
  const existing = inFlight.get(clusterId);
  if (existing) {
    if (!signal) return existing;
    return new Promise<ClusterMetrics>((resolve, reject) => {
      if (signal.aborted) {
        reject(signal.reason ?? new DOMException('Aborted', 'AbortError'));
        return;
      }
      const onAbort = () => reject(signal.reason ?? new DOMException('Aborted', 'AbortError'));
      signal.addEventListener('abort', onAbort, { once: true });
      existing.then(
        (v) => {
          signal.removeEventListener('abort', onAbort);
          resolve(v);
        },
        (e) => {
          signal.removeEventListener('abort', onAbort);
          reject(e);
        },
      );
    });
  }
  // Do not pass a single caller's AbortSignal to the shared request so one
  // unmounting reader does not cancel a coalesced poll still awaited by another.
  const req = api.get<ClusterMetrics>(`/brokers/clusters/${encodeURIComponent(clusterId)}/metrics`).finally(() => {
    if (inFlight.get(clusterId) === req) inFlight.delete(clusterId);
  });
  inFlight.set(clusterId, req);
  if (!signal) return req;
  return new Promise<ClusterMetrics>((resolve, reject) => {
    if (signal.aborted) {
      reject(signal.reason ?? new DOMException('Aborted', 'AbortError'));
      return;
    }
    const onAbort = () => reject(signal.reason ?? new DOMException('Aborted', 'AbortError'));
    signal.addEventListener('abort', onAbort, { once: true });
    req.then(
      (v) => {
        signal.removeEventListener('abort', onAbort);
        resolve(v);
      },
      (e) => {
        signal.removeEventListener('abort', onAbort);
        reject(e);
      },
    );
  });
}
