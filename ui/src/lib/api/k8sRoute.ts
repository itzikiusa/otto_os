// A request's way into a Kubernetes cluster (`k8s_route`): naming it, finding it
// in a URL, reading ports, and the daemon's question before a change on a
// production cluster. Pure, so node unit tests cover it directly.

import type { K8sRoute, K8sRouteKind } from './types/api-client';
import type { K8sResourceKind } from './types/k8s';

/** What can be a target, in the order the picker lists it. */
export const ROUTE_KINDS: { kind: K8sRouteKind; list: K8sResourceKind; label: string }[] = [
  { kind: 'service', list: 'services', label: 'Service' },
  { kind: 'deployment', list: 'deployments', label: 'Deployment' },
  { kind: 'statefulset', list: 'statefulsets', label: 'StatefulSet' },
  { kind: 'pod', list: 'pods', label: 'Pod' },
];

export const listOf = (kind: K8sRouteKind): K8sResourceKind => ROUTE_KINDS.find((k) => k.kind === kind)!.list;

/** `staging · service/orders:8080 in shop`, worded as the daemon words it. */
export function routeLabel(route: K8sRoute, cluster?: string | null): string {
  const target = `${route.kind}/${route.name}:${route.port} in ${route.namespace}`;
  return cluster ? `${cluster} · ${target}` : target;
}

export function sameRoute(a: K8sRoute | null | undefined, b: K8sRoute | null | undefined): boolean {
  return routeKey(a) === routeKey(b);
}

/** A stable text for comparisons, whatever order the members came in. */
export function routeKey(route: K8sRoute | null | undefined): string {
  return route ? JSON.stringify([route.cluster_id, route.namespace, route.kind, route.name, route.port]) : '';
}

/** A stored value as a route; null when a part is missing or of the wrong type. */
export function asRoute(raw: unknown): K8sRoute | null {
  if (typeof raw !== 'object' || raw === null) return null;
  const r = raw as Record<string, unknown>;
  const text = ['cluster_id', 'namespace', 'name'].every((k) => typeof r[k] === 'string' && r[k] !== '');
  return text && ROUTE_KINDS.some((k) => k.kind === r.kind) && validPort(r.port) ? (raw as K8sRoute) : null;
}

/** The route a send takes: the request's own, else the environment's, unless the
 *  request goes through SSH or was told to go directly. */
export function routeInUse(
  request: { k8s_route?: K8sRoute | null; ssh_connection_id?: string | null; settings?: { send_direct?: boolean } },
  env: { k8s_route?: K8sRoute | null } | null | undefined,
): K8sRoute | null {
  if (request.k8s_route) return request.k8s_route;
  return request.ssh_connection_id || request.settings?.send_direct ? null : (env?.k8s_route ?? null);
}

export function validPort(port: unknown): port is number {
  return typeof port === 'number' && Number.isInteger(port) && port > 0 && port < 65536;
}

export interface RouteHint {
  namespace: string;
  name: string;
  port: number;
}

/** The service a cluster-internal URL names:
 *  `http://orders.shop.svc.cluster.local:8080` is `orders` in `shop`, port 8080. */
export function routeFromUrl(url: string): RouteHint | null {
  const text = url.trim();
  let parsed: URL;
  try {
    parsed = new URL(/^[a-z][a-z\d+.-]*:\/\//i.test(text) ? text : `http://${text}`);
  } catch {
    return null;
  }
  const labels = parsed.hostname.toLowerCase().split('.');
  const svc = labels.indexOf('svc');
  if (svc < 2 || !labels[svc - 1] || !labels[svc - 2]) return null;
  const secure = ['https:', 'wss:', 'grpcs:'].includes(parsed.protocol);
  // A pod of a headless service (`db-0.db.shop.svc`) still names the service.
  return { name: labels[svc - 2], namespace: labels[svc - 1], port: Number(parsed.port) || (secure ? 443 : 80) };
}

/** The TCP ports of a service row's `80:30080/TCP,443/TCP`. */
export function servicePorts(ports: string | undefined): number[] {
  const out = (ports ?? '').split(',').filter((p) => !/\/(?!tcp$)/i.test(p.trim())).map((p) => parseInt(p, 10));
  return [...new Set(out.filter(validPort))];
}

/** The TCP container ports a pod's or workload's manifest declares. */
export function manifestPorts(manifest: unknown): number[] {
  const spec = (manifest as { spec?: Record<string, unknown> } | null)?.spec;
  const template = spec?.template as { spec?: Record<string, unknown> } | undefined;
  const containers = (template?.spec ?? spec)?.containers;
  if (!Array.isArray(containers)) return [];
  const ports = containers.flatMap((c: { ports?: { containerPort?: unknown; protocol?: string }[] }) =>
    (Array.isArray(c?.ports) ? c.ports : [])
      .filter((p) => (p.protocol ?? 'TCP') === 'TCP')
      .map((p) => p.containerPort));
  return [...new Set(ports.filter(validPort))];
}

/** The port to take without asking: the URL's if offered, else the only one. */
export function defaultPort(ports: number[], hinted?: number): number | null {
  if (hinted !== undefined && ports.includes(hinted)) return hinted;
  return ports.length === 1 ? ports[0] : null;
}

export interface RouteQuestion {
  /** `POST /orders` */
  what: string;
  /** `service/orders:8080 in shop` */
  target: string;
  cluster: string;
  /** What has to be typed, sent back as `confirm_target`. */
  name: string;
}

/** The daemon's `needs_confirm=k8s_prod` refusal, else null. */
export function routeQuestion(message: string): RouteQuestion | null {
  const m = /needs_confirm=k8s_prod: (.*) goes to (.*) on the production cluster (.*); re-send with confirm_target "([^"]*)"/s.exec(message);
  return m ? { what: m[1], target: m[2], cluster: m[3], name: m[4] } : null;
}
