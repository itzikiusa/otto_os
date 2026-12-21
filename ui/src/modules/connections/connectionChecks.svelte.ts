import { api } from '../../lib/api/client';
import type { DbTestResult, TestClusterResp, TestConnectionResp } from '../../lib/api/types';
import { connectionList } from '../../lib/stores/connectionList.svelte';
import { brokers } from '../../lib/stores/brokers.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { loadErrorText } from '../../lib/loadError';
import { announce } from '../../lib/announce.svelte';
import { DATABASE_KINDS, type ListItem } from './connectionRows';

export function manualChecks() {
  let testing = $state.raw<Record<string, true>>({});
  async function test({ id, conn, cluster, name }: ListItem): Promise<void> {
    if (testing[id]) return;
    const workspace = ws.currentId;
    const current = conn ? connectionList.captureRevision(conn)
      : () => workspace === ws.currentId && !!cluster && brokers.clusters.includes(cluster);
    if (!current()) return;
    const encoded = encodeURIComponent(id);
    const path = cluster ? '/brokers/clusters/' + encoded + '/test'
      : '/connections/' + encoded + (conn && DATABASE_KINDS.includes(conn.kind) ? '/db/test' : '/test');
    testing = { ...testing, [id]: true };
    try {
      const r = await api.post<DbTestResult | TestClusterResp | TestConnectionResp>(path, {});
      if (!current()) return;
      connectionList.recordCheck(id, { ok: r.ok, message: r.message, latencyMs: r.latency_ms ?? null,
        serverVersion: 'server_version' in r ? r.server_version ?? null : null });
      announce(name + (r.ok ? ' test passed' : ' test failed'), { assertive: !r.ok });
    } catch (e) {
      if (!current()) return;
      connectionList.recordCheck(id, { ok: false, message: 'Test couldn’t complete — ' + loadErrorText(e), latencyMs: null });
      announce('Couldn’t test ' + name, { assertive: true });
    } finally {
      const { [id]: _, ...rest } = testing;
      testing = rest;
    }
  }
  return { test, busy: (id: string) => !!testing[id] };
}
