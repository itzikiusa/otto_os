import type { SshTunnelConfig } from '../../lib/api/types';
import type { ListItem } from './connectionRows.ts';
import { bootstrapAddresses, sshHops } from './connectionEndpoints.ts';

// Suggest only peers in the same scope and environment. Distinct SSH users
// and keys at the same address can legitimately represent different hosts.
export function duplicatePeers(target: ListItem, items: ListItem[]): ListItem[] {
  if (!target.destination || target.kind === 'custom') return [];
  function signature(i: ListItem) {
    const c = i.conn ?? i.cluster;
    const p = i.conn?.params;
    const tunnel = (p?.ssh ?? i.cluster?.ssh) as SshTunnelConfig | undefined;
    const hosts = i.cluster ? bootstrapAddresses(i.cluster.bootstrap_servers).map(h => h.toLowerCase()).sort() : i.destination.toLowerCase();
    return JSON.stringify([c?.workspace_id, i.environment, i.readOnly, i.kind, hosts, i.database,
      p?.user ?? i.cluster?.sasl_username, p?.identity_file, p?.jump, sshHops(tunnel), tunnel?.proxy_jump, tunnel?.user, tunnel?.identity_file,
      i.cluster?.security_protocol]);
  }
  const key = signature(target);
  return items.filter(i => i.id !== target.id && i.kind === target.kind && signature(i) === key);
}
