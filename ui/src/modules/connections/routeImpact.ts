import type { RecoverApiTunnelReq, TestConnectionResp, ApiOverviewRequest, BrokerCluster, Connection, SshTunnelConfig } from '../../lib/api/types';
import { api } from '../../lib/api/client';
import { workbenchOpenState as tabs } from '../../lib/stores/workbenchOpenState.svelte';
import { brokers } from '../../lib/stores/brokers.svelte';
import { connectionList } from '../../lib/stores/connectionList.svelte';
import { confirmer } from '../../lib/confirm.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { connectionHops } from './connectionEndpoints';
import { connectionRoute } from '../../lib/database/connectionTarget';

// The picker copies an SSH configuration. Copies are separate profiles:
// saving a bastion affects ID references only. Do not claim that every use
// of the same host will be rerouted.
export function sameBastion(c: Connection, tunnel?: SshTunnelConfig | null) {
  const p = c.params;
  return !!tunnel && p.host === tunnel.host && Number(p.port || 22) === (tunnel.port || 22) &&
    String(p.user || '') === (tunnel.user || '') && String(p.identity_file || '') === (tunnel.identity_file || '') &&
    String(p.jump || '') === (tunnel.proxy_jump || '');
}

export function copiedRoutes(profile: Connection, connections: Connection[], clusters: BrokerCluster[]) {
  return [
    ...connections.filter(c => c.kind !== 'ssh' && sameBastion(profile, c.params.ssh as SshTunnelConfig)).map(c => c.name),
    ...clusters.filter(c => sameBastion(profile, c.ssh)).map(c => c.name + ' (Kafka)'),
  ];
}

export async function linkedRequests(workspace: string, id: string, signal?: AbortSignal): Promise<string[]> {
  const requests = await api.get<ApiOverviewRequest[]>('/workspaces/' + encodeURIComponent(workspace) + '/api-client/requests/summaries', signal, { noDedupe: true });
  if (requests.some(r => r.has_ssh && !r.ssh_connection_id)) throw new Error('Incomplete request summaries');
  // The path workspace gates access. The server scopes the response to
  // every visible API workspace. Disambiguate same-name request copies.
  const linked = requests.filter(r => r.ssh_connection_id === id);
  const counts = new Map<string, number>();
  for (const row of linked) counts.set(row.name, (counts.get(row.name) ?? 0) + 1);
  return linked.map(r => counts.get(r.name) === 1 ? r.name : r.name + ' · ' + r.method + ' #' + r.id.slice(-6));
}

export async function warmApiTunnel(workspace: string, profile: Connection): Promise<string> {
  const { host, user, port, identity_file, jump } = profile.params;
  const body: RecoverApiTunnelReq = { workspace_id: workspace, kind: 'ssh',
    params: { ssh_connection_id: profile.id, expected: { host, user, port, identity_file, jump } } };
  const result = await api.post<TestConnectionResp>('/connections/unsaved/test?inspect=api_tunnel', body);
  return result.ok ? 'API tunnel ready. No requests sent.' : result.message || 'API tunnel unavailable.';
}

type QueryLabel = { connId: string; tab: { name: string } };

export function tabNames(queries: QueryLabel[], connectionIds: Set<string>): string[] {
  return queries.filter(row => connectionIds.has(row.connId)).map(row => row.tab.name || 'Untitled');
}

export async function reviewRouteChange(profile: Connection, next: Connection['params']): Promise<boolean> {
  const current = connectionList.captureRevision(profile);
  const before = connectionRoute(profile).host || 'No destination';
  const after = connectionRoute({ ...profile, params: next }).host || 'No destination';
  const lines = [profile.name, before === after ? before + ' · Route settings changed' : before + ' → ' + after];
  const previous = connectionHops(profile);
  const future = connectionHops({ ...profile, params: next });
  const hops = (parts: string[]) => parts.join(' → ') || 'Direct';
  if (hops(previous.explorer) !== hops(future.explorer)) lines.push('Database Explorer · ' + hops(previous.explorer) + ' → ' + hops(future.explorer));
  if (hops(previous.terminal) !== hops(future.terminal)) lines.push('SSH jumps · ' + hops(previous.terminal) + ' → ' + hops(future.terminal));
  const priorTunnel = profile.params.ssh as SshTunnelConfig | undefined;
  const nextTunnel = next.ssh as SshTunnelConfig | undefined;
  if (profile.params.identity_file !== next.identity_file || profile.params.user !== next.user ||
    priorTunnel?.identity_file !== nextTunnel?.identity_file || priorTunnel?.user !== nextTunnel?.user) {
    lines.push('The sign-in user or key changed.');
  }
  let approveReconnect = false;
  const queries = tabs.dbStoreLoaded ? (await import('../../lib/stores/database.svelte')).database.openQueryTabs() : [];
  if (tabs.openConnIds.includes(profile.id)) {
    const names = tabNames(queries, new Set([profile.id]));
    lines.push('Open in Database Explorer' + (names.length ? ' · ' + names.join(', ') : ''));
    lines.push('Close this profile in Database Explorer before changing its route. Reopen it explicitly after saving.');
  }
  const terminals = tabs.sshTabs.filter(t => t.connId === profile.id && tabs.sshStatus(t.sessionId) !== 'exited');
  if (terminals.length) {
    lines.push('Open terminal sessions · ' + terminals.map(t => t.name + ' #' + t.sessionId.slice(-6)).join(', '));
    lines.push('Existing sessions keep their original destination. Reconnect each terminal to use the new route.');
  }
  if (profile.kind === 'ssh' && ws.currentId) {
    const copies = copiedRoutes(profile, connectionList.rows, brokers.clusters);
    if (copies.length) {
      lines.push('Independent copies keep their current settings · ' + copies.join(', '));
      const ids = new Set(connectionList.rows.filter(c => c.kind !== 'ssh' &&
        sameBastion(profile, c.params.ssh as SshTunnelConfig)).map(c => c.id));
      const names = tabNames(queries, ids);
      if (names.length) lines.push('SQL tabs on those original routes · ' + names.join(', '));
    }
    try {
      const refs = await linkedRequests(ws.currentId, profile.id);
      approveReconnect = refs.length > 0;
      lines.push(refs.length ? 'Linked requests across visible workspaces · ' + refs.join(', ') : 'No linked API requests found across visible workspaces.');
    } catch {
      approveReconnect = true;
      lines.push('Couldn’t check saved API requests. This route may have linked requests.');
    }
    if (approveReconnect) lines.push('Allow linked requests to reconnect through the new route on their next send? Active requests keep their existing tunnel.');
  }
  if (!current()) throw new Error('The connection changed. Reopen the profile before saving.');
  const blocked = tabs.openConnIds.includes(profile.id);
  const ok = await confirmer.ask(lines.join('\n\n'), {
    title: blocked ? 'Close the database first' : 'Change this route?', danger: false,
    confirmLabel: blocked ? 'Keep editing' : approveReconnect ? 'Save and allow reconnect' : 'Save changes',
  });
  return !blocked && ok && current() && !tabs.openConnIds.includes(profile.id);
}
