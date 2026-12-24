// The form of a RabbitMQ or ActiveMQ connection. Pure; unit/messageModel.test.ts.
import type { BrokerKind, MessageConnection, MessageEnvironment, UpsertMessageConnectionReq, K8sRoute, Id } from '../../../lib/api/types';

export interface ConnectionDraft {
  kind: BrokerKind;
  flavour: 'classic' | 'artemis';
  name: string;
  environment: MessageEnvironment;
  hosts: string;
  /** Empty: the usual port. */
  port: string;
  vhost: string;
  username: string;
  /** Null keeps the stored one; empty clears it. */
  password: string | null;
  tls: boolean;
  ca_pem: string;
  client_cert_pem: string;
  client_key: string | null;
  ssh_connection_id: Id | null;
  k8s_route: K8sRoute | null;
}

export const defaultPort = (kind: BrokerKind, tls: boolean): number =>
  kind === 'rabbitmq' ? (tls ? 5671 : 5672) : tls ? 61614 : 61613;

export function connectionDraft(kind: BrokerKind, c: MessageConnection | null): ConnectionDraft {
  const s = c?.settings;
  return {
    kind, flavour: s?.flavour ?? 'classic', name: c?.name ?? '', environment: c?.environment ?? 'dev',
    hosts: s?.hosts ?? '', port: s && s.port !== defaultPort(kind, s.tls) ? String(s.port) : '',
    vhost: s?.vhost ?? '', username: s?.username ?? '', password: s?.has_password ? null : '',
    tls: s?.tls ?? false, ca_pem: s?.ca_pem ?? '', client_cert_pem: s?.client_cert_pem ?? '', client_key: s?.has_client_key ? null : '',
    ssh_connection_id: s?.ssh_connection_id ?? null, k8s_route: s?.k8s_route ?? null,
  };
}

/** What still has to be filled in, or null. */
export function connectionProblem(d: ConnectionDraft): string | null {
  if (!d.name.trim()) return 'Give the connection a name.';
  if (!d.hosts.trim() && !d.k8s_route) return 'Enter the broker’s host.';
  const port = Number(d.port);
  if (d.port.trim() && !(Number.isInteger(port) && port >= 1 && port <= 65535)) return 'The port is a number from 1 to 65535.';
  if (d.tls && !!d.client_cert_pem.trim() && d.client_key === '') return 'The client certificate needs its private key.';
  return null;
}

export function connectionBody(d: ConnectionDraft): UpsertMessageConnectionReq {
  return {
    kind: d.kind, name: d.name.trim(), environment: d.environment, hosts: d.hosts.trim(), vhost: d.vhost.trim(), username: d.username.trim(), tls: d.tls,
    ...(d.kind === 'activemq' ? { flavour: d.flavour } : {}),
    port: d.port.trim() ? Number(d.port) : null,
    ...(d.password === null ? {} : { password: d.password }),
    ca_pem: d.ca_pem.trim() || null,
    client_cert_pem: d.client_cert_pem.trim() || null,
    ...(d.client_key === null ? {} : { client_key: d.client_key }),
    ssh_connection_id: d.ssh_connection_id, k8s_route: d.k8s_route,
  };
}
