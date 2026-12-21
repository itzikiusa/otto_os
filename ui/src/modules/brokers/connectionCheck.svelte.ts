import { untrack } from 'svelte';
import { api } from '../../lib/api/client';
import type { BrokerCluster, TestClusterResp } from '../../lib/api/types';
import { loadErrorText } from '../../lib/loadError';
import { toasts } from '../../lib/toast.svelte';
import { clusterProbe, type ProbeState } from './clusterProbe';

export function connectionCheck(selected: () => BrokerCluster | null | undefined) {
  let status = $state.raw<ProbeState>({ phase: 'idle' });
  const probe = clusterProbe(
    (id, signal) => api.post<TestClusterResp>(`/brokers/clusters/${encodeURIComponent(id)}/test`, {}, signal),
    loadErrorText,
    (id, state, manual) => {
      if (selected()?.id !== id) return;
      status = state;
      if (state.phase === 'ready' || state.phase === 'error') {
        const ok = state.phase === 'ready';
        // Connections' recent checks are secondary. Loading its history
        // must never postpone, replace or fail the live tunnel result.
        void import('../../lib/stores/connectionList.svelte').then(({ connectionList }) => {
          if (status === state && selected()?.id === id) {
            connectionList.recordCheck(id, { ok, message: state.message, latencyMs: ok ? state.latencyMs : null });
          }
        }).catch(() => {});
        if (manual && ok) toasts.success('Connected', `${state.message} · ${state.latencyMs} ms`);
        if (manual && !ok) toasts.error('Couldn’t connect', state.message);
      }
    },
  );
  $effect(() => {
    const cluster = selected();
    status = { phase: 'idle' };
    if (cluster?.ssh) untrack(() => probe.start(cluster.id));
    return () => { probe.cancel(); status = { phase: 'idle' }; };
  });
  return {
    get status() { return status; },
    test() {
      const id = selected()?.id;
      if (id) probe.start(id, true);
    },
  };
}
