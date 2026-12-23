// A request's way into a cluster: what a URL suggests, which ports a target
// offers, and the daemon's question before a change on production.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  asRoute, defaultPort, manifestPorts, routeFromUrl, routeInUse, routeLabel, routeQuestion, sameRoute, servicePorts,
} from '../src/lib/api/k8sRoute.ts';

const route = { cluster_id: 'c1', namespace: 'shop', kind: 'service', name: 'orders', port: 8080 } as const;

test('a cluster-internal URL names its namespace, service and port', () => {
  assert.deepEqual(routeFromUrl('http://orders.shop.svc.cluster.local:8080/v1?x=1'), { name: 'orders', namespace: 'shop', port: 8080 });
  assert.deepEqual(routeFromUrl('orders.shop.svc'), { name: 'orders', namespace: 'shop', port: 80 });
  assert.deepEqual(routeFromUrl('wss://orders.shop.svc/live'), { name: 'orders', namespace: 'shop', port: 443 });
  assert.deepEqual(routeFromUrl('http://db-0.db.shop.svc.cluster.local:5432'), { name: 'db', namespace: 'shop', port: 5432 });
});

test('any other URL suggests nothing', () => {
  for (const url of ['', 'https://api.example.com', 'http://svc.example.com', 'http://orders.svc', '{{host}}/v1', 'http://']) {
    assert.equal(routeFromUrl(url), null, url);
  }
});

test('ports come from the service row or the containers, TCP only', () => {
  assert.deepEqual(servicePorts('80:30080/TCP,443/TCP,53/UDP'), [80, 443]);
  assert.deepEqual(servicePorts(undefined), []);
  const containers = [{ ports: [{ containerPort: 8080 }, { containerPort: 53, protocol: 'UDP' }] }, {}, { ports: [{ containerPort: 9090, protocol: 'TCP' }] }];
  assert.deepEqual(manifestPorts({ spec: { containers } }), [8080, 9090]);
  assert.deepEqual(manifestPorts({ spec: { template: { spec: { containers } } } }), [8080, 9090]);
  assert.deepEqual(manifestPorts(null), []);
});

test('a port is taken without asking only when there is no doubt', () => {
  assert.equal(defaultPort([80, 8080], 8080), 8080);
  assert.equal(defaultPort([80, 8080], 9000), null);
  assert.equal(defaultPort([8080], 80), 8080);
  assert.equal(defaultPort([]), null);
});

test('a stored route is used only when it is whole', () => {
  assert.deepEqual(asRoute({ ...route }), route);
  for (const broken of [null, 'x', { ...route, port: '8080' }, { ...route, port: 0 }, { ...route, kind: 'node' }, { ...route, name: '' }]) {
    assert.equal(asRoute(broken), null);
  }
  assert.ok(sameRoute(route, { port: 8080, name: 'orders', kind: 'service', namespace: 'shop', cluster_id: 'c1' }));
  assert.ok(sameRoute(null, undefined));
  assert.equal(sameRoute(route, { ...route, cluster_id: 'c2' }), false);
  assert.equal(routeLabel(route, 'staging'), 'staging · service/orders:8080 in shop');
});

test('the request’s own choice wins over the environment’s', () => {
  const env = { k8s_route: { ...route, cluster_id: 'env' } };
  assert.equal(routeInUse({ k8s_route: route }, env)?.cluster_id, 'c1');
  assert.equal(routeInUse({}, env)?.cluster_id, 'env');
  assert.equal(routeInUse({ ssh_connection_id: 'bastion' }, env), null);
  assert.equal(routeInUse({ settings: { send_direct: true } }, env), null);
  assert.equal(routeInUse({}, null), null);
});

test('the production question is read out of the refusal', () => {
  const said = 'conflict: needs_confirm=k8s_prod: POST /orders goes to service/orders:8080 in shop on the production cluster live-eu; re-send with confirm_target "orders"';
  assert.deepEqual(routeQuestion(said), { what: 'POST /orders', target: 'service/orders:8080 in shop', cluster: 'live-eu', name: 'orders' });
  assert.equal(routeQuestion('conflict: needs_confirm=new_host: host \'x\''), null);
});
