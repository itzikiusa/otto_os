import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { recoverStack, recoverySteps, type StackProgress } from '../src/modules/containers/stack-recovery.ts';
import { previewText, architectureHint, pullEstimate, sharingText, diskRows, networkNotes, exposure, composeDrift, sanitizedRun, mountAdvice, mergeWindow, restartExplanation } from '../src/modules/containers/engine-review.ts';
import { applyPullStreamEvent, shouldRefresh } from '../src/modules/containers/containers-perf.ts';
import { buildOfflineDetail } from '../src/modules/containers/containers-util.ts';
import type { ContainerDetail, ContainerSummary, ContainersStatusResp } from '../src/lib/api/types/containers.ts';

const engineA = 'a'.repeat(64);
const engineB = 'b'.repeat(64);
const members = (target: string) => ['web', 'db'].map((name, i) => ({
  short_id: target.slice(0, 12), image: 'nginx', image_id: 'sha256:' + target, command: '', created: 1,
  status: 'Exited', ports: [], mounts_count: 0, networks: [],
  name, id: target.slice(0, 12) + i, compose_service: name, compose_project: 'shop', state: 'exited',
  labels: { 'com.docker.compose.depends_on': i ? '' : 'db:service_healthy:false', 'com.docker.compose.config-hash': target },
})) as ContainerSummary[];

test('OT-30.01 preview separates exact IDs from protected database data', () => {
  const text = previewText({ fingerprint: 'p', rows: [
    { kind: 'images', id: 'abc', name: 'unused', owner: 'Untagged', keep: null },
    { kind: 'volumes', id: 'db', name: 'db', owner: 'Unknown', keep: 'Unattached' },
  ] });
  assert.match(text, /Remove \(1\)[\s\S]*abc[\s\S]*Protected \(1\)[\s\S]*Unattached/);
});

test('OT-30.02 delayed readiness gates web, a failed database retains original logs', async () => {
  for (const failure of [false, true]) {
    const [web, db] = members(engineA);
    const started: string[] = [];
    const history: StackProgress[] = [];
    let attempts = 0;
    const result = await recoverStack({
      logs: async (id) => ({ container_id: id, truncated: false, lines: [{ stream: 'stderr', text: 'original ' + id }] }),
      start: async (id, target) => {
        assert.equal(target, engineA);
        if (id === web.id) assert.equal(attempts, 3);
        started.push(id);
      },
      restart: async () => assert.fail(),
      inspect: async (id) => ({ id, running: true, health: id === db.id && ++attempts < 3 ? 'starting' : failure ? 'unhealthy' : 'healthy' }) as ContainerDetail,
    }, [web, db], 'shop', engineA, false, new AbortController().signal, (p) => history.push(p), async () => {});
    assert.deepEqual(started, failure ? [db.id] : [db.id, web.id]);
    assert.equal(result.failed.length, failure ? 1 : 0);
    assert.equal(history.at(-1)?.logs[db.id], ' original ' + db.id);
    assert.throws(() => recoverySteps([web]), /Missing dependency/);
    db.labels['com.docker.compose.depends_on'] = 'web:service_started:false';
    assert.throws(() => recoverySteps([db, web]), /Circular dependency/);
  }
});

test('OT-30.03–26 identical names on two contexts reconnect with the original target and immutable ID', async () => {
  const calls: URL[] = [];
  const request = (path: string) => { calls.push(new URL(path, 'http://fixture')); };
  const { containersApi } = loadSource(new URL('../src/lib/api/containers.ts', import.meta.url), {
    './client': { api: { get: request, post: request, del: request } },
  });
  for (const target of [engineA, engineB, engineA]) {
    const [web] = members(target);
    const { id } = web;
    const signal = new AbortController().signal;
    const initial = calls.length;
    containersApi.inspect(id, signal, target);
    containersApi.insights(id, target, signal);
    containersApi.logs(id, {}, signal, target);
    containersApi.stats(id, signal, target);
    containersApi.exec(id, { workspace_id: 'local', command: ['sh'] }, target);
    containersApi.remove(id, {}, target);
    containersApi.disk(target, signal);
    containersApi.events(target, 10, signal);
    containersApi.listVolumes(signal, target);
    containersApi.inspectImage('nginx:stable', signal, target);
    containersApi.sharing('sha256:' + target, target);
    for (const [index, url] of calls.slice(initial).entries()) {
      assert.equal(url.searchParams.get('target'), target);
      if (index < 6) assert.ok(url.pathname.includes(id));
    }
    assert.equal(web.name, 'web');
  }
  assert.equal(calls[0].href, calls[22].href);
  assert.notEqual(calls[0].href, calls[11].href);
});

test('OT-30.05–09, 13, 16–19, 24–25 diagnostics isolate each context and omit secrets', () => {
  for (const target of [engineA, engineB, engineA]) {
    const [web, db] = members(target);
    const detail = {
      ...web, created: '', running: false, paused: false, restarting: false, pid: 23, exit_code: 137,
      restart_policy: 'always', entrypoint: [], working_dir: '', hostname: 'web', mounts: [],
      image_id: 'sha256:' + target,
      env: [{ key: 'TOKEN', value: 'private', secret: true, masked: false }, { key: 'x;bad', value: 'private', secret: true, masked: false }],
      ports: [{ ip: '0.0.0.0', public_port: 8080, private_port: 80, protocol: 'tcp' }],
      networks: [{ name: 'shop', network_id: 'shop', ip_address: '', gateway: '', mac_address: '', aliases: ['alias'] }], oom_killed: true, cmd: ['private'],
    } as ContainerDetail;
    assert.match(sanitizedRun(detail), /127.0.0.1:8080:80\/tcp -e TOKEN=REDACTED/);
    assert.ok(sanitizedRun(detail).endsWith(target));
    assert.doesNotMatch(sanitizedRun(detail), /private|bad/);
    assert.equal(exposure(detail.ports[0]), 'Beyond loopback');
    assert.equal(exposure({ ...detail.ports[0], ip: '::1' }), 'Loopback');
    assert.match(mountAdvice({ mount_type: 'bind', source: '/host', destination: '/data', mode: 'ro', rw: false }), /Read-only/);
    assert.match(architectureHint('aarch64', 'amd64'), /emulation/);
    assert.match(architectureHint('aarch64', 'arm64'), /Native/);
    assert.match(restartExplanation(detail), /memory/);
    assert.match(networkNotes([detail, { ...detail, name: db.name, networks: [] }])[0], /no Docker network/);
    assert.match(networkNotes([detail, { ...detail, name: db.name, compose_service: db.name }])[0], /alias/);
    assert.deepEqual(composeDrift([web], 'web ' + target), []);
    assert.match(composeDrift([web], 'web ' + 'c'.repeat(64))[0], /differs/);
    const rows = diskRows(web.id, ['db'], { layers: { [web.id]: 30 }, volumes: { db: 15 } }, { layers: { [web.id]: 20 }, volumes: { db: 4 } });
    assert.deepEqual(rows.map((r) => r.delta), [10, 11]);
  }
});

test('OT-30.10–11 pull keeps download totals through extraction and counts existing layers', () => {
  const initial = { reference: 'img', status: 'running' as const, layers: {}, digest: null, error: null, summary: '', events: [] };
  const event = { phase: 'progress', reference: 'img', id: 'abc', status: 'Downloading', total: 200 };
  const download = applyPullStreamEvent(initial, event);
  const unpack = applyPullStreamEvent(download, { ...event, status: 'Extracting', total: 999 });
  const cached = applyPullStreamEvent(unpack, { ...event, id: 'xyz', status: 'Already exists' });
  assert.deepEqual(pullEstimate(cached), { bytes: 200, cached: 1, pending: 0 });
  assert.match(sharingText({ id: 'img', shared: { 'sha256:123': ['api:v1'] }, total: 2, unknown: 0 }), /1 of 2[\s\S]*api:v1/);
});

test('OT-30.14–15 synchronized tail keeps a fragment and sub-millisecond ordering', () => {
  const rows = mergeWindow([
    { name: 'api', lines: [{ timestamp: '2026-01-01T00:00:00.090002Z', text: 'fragment' }] },
    { name: 'db', lines: [{ timestamp: '2026-01-01T00:00:00.090001Z', text: 'ready' }] },
  ]);
  assert.deepEqual(rows.map((r) => r.text), ['ready', 'fragment']);
});

test('OT-30.21, 26 separate socket denial from startup failure and recover from missed events', () => {
  const text = buildOfflineDetail({ error: 'Permission denied' } as ContainersStatusResp, null, 'VM failed');
  assert.match(text, /Socket access denied/);
  assert.match(text, /Kiri startup failed/);
  const events = { changed: [], missed: false, until: 3 };
  assert.equal(shouldRefresh(events, 0, 10), false);
  assert.equal(shouldRefresh({ ...events, missed: true }, 0, 10), true);
  assert.equal(shouldRefresh({ ...events, changed: ['db'] }, 0, 10), true);
  assert.equal(shouldRefresh(null, 0, 10), true);
  assert.equal(shouldRefresh(events, 0, 30_000), true);
});
