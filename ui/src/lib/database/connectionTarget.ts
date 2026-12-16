import type { Connection } from '../api/types';

function str(v: unknown): string {
  return v == null ? '' : String(v);
}

export function connectionRoute(c: Connection) {
  const p = (c.params ?? {}) as Record<string, unknown>;
  let host = str(p.host || p.uri || p.url || p.conn_string || p.path);
  // A URI may carry credentials; show only where it points.
  host = host.replace(/^[a-z+]+:\/\/(?:[^@/]*@)?/i, '').replace(/[/?].*$/, '');
  const port = p.port != null && p.port !== '' ? `:${str(p.port)}` : '';
  const target = host ? `${host}${host.includes(':') ? '' : port}` : '';
  const ssh = (p.ssh ?? null) as Record<string, unknown> | null;
  const via = str(ssh?.host || p.jump);
  return { destination: target || via, via: target ? via : '', host: via && target ? `${via} → ${target}` : target || via };
}

export function hostOf(c: Connection): string {
  return connectionRoute(c).host;
}

export function databaseName(c: Connection | null, activeDb: string | null): string {
  const name = activeDb || c?.params?.database || c?.params?.db;
  return typeof name === 'string' && name.trim() ? name.trim() : 'Default database';
}

export function executionTarget(c: Connection, activeDb: string | null): string {
  const env = c.environment === 'prod' ? 'Production' : c.environment === 'staging' ? 'Staging' : 'Development';
  return [c.name, hostOf(c), databaseName(c, activeDb), env].filter(Boolean).join(' · ');
}
