import type { TestClusterResp } from '../../lib/api/types';

export type ProbeState =
  | { phase: 'idle' | 'connecting' }
  | { phase: 'ready'; message: string; latencyMs: number }
  | { phase: 'error'; message: string };

/** One owner per viewer. Cancelling also retires a request that ignores abort. */
export function clusterProbe(
  request: (id: string, signal: AbortSignal) => Promise<TestClusterResp>,
  describe: (error: unknown) => string,
  publish: (id: string, state: ProbeState, manual: boolean) => void,
  timeoutMs = 20_000,
) {
  let cancel = () => {};
  function start(id: string, manual = false) {
    cancel();
    const controller = new AbortController();
    let active = true;
    function finish(state: ProbeState) {
      if (!active) return;
      retire();
      publish(id, state, manual);
    }
    const timer = setTimeout(() => finish({ phase: 'error', message: 'Connection check timed out. Check the network and retry.' }), timeoutMs);
    function retire() {
      active = false;
      clearTimeout(timer);
      controller.abort();
    }
    cancel = retire;
    publish(id, { phase: 'connecting' }, manual);
    void request(id, controller.signal).then(r => {
      if (r.ok) finish({ phase: 'ready', message: r.message, latencyMs: r.latency_ms });
      else finish({ phase: 'error', message: r.message || 'Connection failed.' });
    }, e => finish({ phase: 'error', message: describe(e) }));
  }
  return { start, cancel: () => cancel() };
}
