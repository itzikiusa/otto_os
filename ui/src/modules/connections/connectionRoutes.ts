import type { Connection, ConnectionKind, SshTunnelConfig } from '../../lib/api/types';
import { sshHops } from './connectionEndpoints.ts';

type Params = Connection['params'];

export function describeRoutes(params: Params) {
  const ssh = params.ssh as SshTunnelConfig | undefined;
  const explorer = sshHops(ssh);
  const terminal = sshHops(null, params.jump);
  return { explorer, terminal };
}

// The terminal starts its client on ONE SSH host (not a ProxyJump list).
// Test reachability from the same host with the local driver, using an
// ephemeral tunnel. Never borrow a key, hop or port from Explorer.
export function terminalProbe(params: Params): Params {
  const { ssh: _explorer, jump, identity_file, ...direct } = params;
  if (jump == null) return direct;
  const match = /^(?:([^@\s]+)@)?(\[[\da-f:]+\]|[\w.-]+)$/i.exec(String(jump));
  if (!match || match[1]?.startsWith('-') || match[2].startsWith('-')) {
    throw new Error('Use one SSH host or user@host for the terminal. Set a custom port in SSH config.');
  }
  return { ...direct, ssh: { host: match[2], ...(match[1] ? { user: match[1] } : {}),
    ...(identity_file ? { identity_file } : {}) } };
}

export function routeEdited(kind: ConnectionKind, old: Params, next: Params): boolean {
  if (kind === 'custom') return false;
  // The form rebuilds tunnel and TLS objects in UI field order. Key
  // insertion order alone must not force closing a live database.
  function value(v: unknown): unknown {
    if (Array.isArray(v)) return v.map(value);
    if (!v || typeof v !== 'object') return v;
    return Object.entries(v).sort(([a], [b]) => a.localeCompare(b)).map(([k, item]) => [k, value(item)]);
  }
  return ['host', 'port', 'user', 'jump', 'identity_file', 'ssh', 'conn_string', 'tls', 'secure']
    .some(key => JSON.stringify(value(old[key])) !== JSON.stringify(value(next[key])));
}

export function rotationPending(existing: Connection | null, secret: string, tested: boolean, unchanged: boolean): boolean {
  return !!existing?.secret_ref && existing.kind !== 'custom' && secret !== '' && !(tested && unchanged);
}

export function pendingTabs(id: string, rows: { connId: string; tab: { running: boolean; pending?: unknown; name: string } }[]): string[] {
  return rows.filter(r => r.connId === id && (r.tab.running || r.tab.pending)).map(r => r.tab.name || 'Untitled query');
}
