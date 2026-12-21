import type { Connection, SshTunnelConfig } from '../../lib/api/types';
import type { ListItem } from './connectionRows.ts';
import { KIND_LABEL } from '../../lib/database/kindLabel.ts';

// Only endpoint text belongs in search results and clipboard summaries. Drop
// userinfo, paths and query options, even from older imported profiles.
function endpoint(value: string): string {
  const authority = value.trim().replace(/^[a-z][a-z+.-]*:\/\//i, '').split(/[/?#]/)[0];
  const host = authority.slice(authority.lastIndexOf('@') + 1);
  return /^[\w.:[\]%-]+$/u.test(host) ? host : '';
}

export function bootstrapAddresses(value: string): string[] {
  return [...new Set(value.split(',').map(endpoint).filter(Boolean))];
}

export function sshHops(tunnel?: Partial<SshTunnelConfig> | null, jump?: unknown): string[] {
  const chain = String(tunnel?.proxy_jump || jump || '').split(',').map(endpoint).filter(Boolean);
  const host = endpoint(String(tunnel?.host || ''));
  if (host) {
    const base = host.includes(':') && !host.startsWith('[') ? '[' + host + ']' : host;
    chain.push(tunnel?.port ? base + ':' + tunnel.port : base);
  }
  return chain;
}

export function connectionHops(c: Connection) {
  const tunnel = c.params.ssh as SshTunnelConfig | undefined;
  const explorer = sshHops(tunnel);
  const terminal = sshHops(null, c.params.jump);
  return { explorer, terminal };
}

export function addressMatches(candidate: string, term: string, hop = false): boolean {
  const address = candidate.toLowerCase();
  const host = address.replace(/:\d+$/, '');
  return address === term || host === term || (hop && host === address && address + ':22' === term);
}

export function environmentLabel(item: ListItem, showWrite = false): string {
  const env = item.environment === 'prod' ? 'Production' : item.environment === 'staging' ? 'Staging' : item.environment === 'dev' ? 'Development' : '';
  return [env, item.readOnly ? 'read-only' : showWrite ? 'read/write' : ''].filter(Boolean).join(' · ');
}

export function copySummary(item: ListItem): string {
  return [environmentLabel(item, true), KIND_LABEL[item.kind], item.name, endpoint(item.destination),
    item.database, item.via && 'via ' + item.via].filter(Boolean).join(' · ');
}
