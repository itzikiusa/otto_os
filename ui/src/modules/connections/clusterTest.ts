// "Test" on a Kafka cluster's row: says the result, and the row keeps it.
import { api } from '../../lib/api/client';
import type { BrokerCluster, TestClusterResp } from '../../lib/api/types';
import { loadErrorText } from '../../lib/loadError';
import { connectionList } from '../../lib/stores/connectionList.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';

export async function testCluster(cl: BrokerCluster): Promise<void> {
  try {
    const r = await api.post<TestClusterResp>(`/brokers/clusters/${encodeURIComponent(cl.id)}/test`, {});
    connectionList.recordCheck(cl.id, { ok: r.ok, message: r.message, latencyMs: r.ok ? (r.latency_ms ?? null) : null });
    if (r.ok) toasts.success('Connected', `${r.message} · ${r.latency_ms}ms`);
    else toasts.error('Couldn’t connect', r.message);
  } catch (e) {
    connectionList.recordCheck(cl.id, { ok: false, message: loadErrorText(e), latencyMs: null });
    toastError('Couldn’t run the test', e);
  }
}
