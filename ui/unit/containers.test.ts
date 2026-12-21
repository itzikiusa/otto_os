// Unit tests for Otto's Containers module pure helpers and ⌘K commands:
// compose stack grouping, initial selection, search/state filtering, env secret
// masking, port formatting/URL generation, run-modal parsers, and ⌘K commands.

import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource, deferred } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

import type {
  ContainerDetail,
  ContainerSummary,
  ContainersStatusResp,
  DockerContextInfo,
  EnvEntry,
  ImageSummary,
  NetworkSummary,
  PortMapping,
  RuntimeStatusResp,
  VolumeSummary,
} from '../src/lib/api/types/containers.ts';
import {
  SECRET_MASK,
  applyPullStreamEvent,
  buildOfflineDetail,
  clampLogLineText,
  composeProjectOf,
  computeStackStats,
  containerActionConfirm,
  containerHealthInfo,
  containerStateInfo,
  dedupePorts,
  displayEnvEntry,
  enforceLogRetentionBudget,
  engineKindLabel,
  extractIncrementalLogLines,
  filterContainers,
  filterImages,
  filterIndexedContainers,
  filterLogLines,
  filterNetworks,
  filterVolumes,
  flattenContainerGroups,
  formatLogsForCopy,
  formatPortMapping,
  formatPortsSummary,
  groupContainersByProject,
  imageDisplayName,
  imageUsageState,
  indexContainers,
  lastLogSinceSeconds,
  maskEnvValue,
  paginateItems,
  parseCommandArgs,
  parseCommandArgsResult,
  parseEnvLines,
  parsePortSpecs,
  pickInitialContainer,
  portUrl,
  runtimeStateInfo,
  stackActionConfirm,
  volumeSizeLabel,
  volumeUsageState,
  type ImagePullJob,
} from '../src/modules/containers/containers-util.ts';
import { buildContainerCommands } from '../src/lib/uiCommands/containers.ts';

function makeContainer(overrides: Partial<ContainerSummary> = {}): ContainerSummary {
  return {
    id: 'c-default-1234567890ab',
    short_id: 'c-default-12',
    name: 'web',
    image: 'nginx:alpine',
    image_id: 'sha256:111',
    command: 'nginx -g "daemon off;"',
    created: 1_700_000_000,
    state: 'running',
    status: 'Up 2 hours',
    health: null,
    compose_project: null,
    compose_service: null,
    ports: [],
    labels: {},
    networks: ['bridge'],
    mounts_count: 0,
    ...overrides,
  };
}

describe('containers compose grouping and ordering', () => {
  it('groups by com.docker.compose.project label or compose_project field and places standalone last', () => {
    const items: ContainerSummary[] = [
      makeContainer({ id: '1', name: 'solo-old', state: 'exited', created: 100 }),
      makeContainer({
        id: '2',
        name: 'payments-db',
        state: 'running',
        created: 200,
        labels: { 'com.docker.compose.project': 'payments', 'com.docker.compose.service': 'db' },
      }),
      makeContainer({
        id: '3',
        name: 'payments-api',
        state: 'exited',
        created: 300,
        compose_project: 'payments',
        compose_service: 'api',
      }),
      makeContainer({
        id: '4',
        name: 'alpha-cache',
        state: 'running',
        created: 150,
        compose_project: 'alpha',
      }),
      makeContainer({ id: '5', name: 'solo-live', state: 'running', created: 50 }),
    ];

    const groups = groupContainersByProject(items);
    assert.deepEqual(
      groups.map((g) => g.label),
      ['alpha', 'payments', 'Standalone'],
    );
    assert.equal(groups[0].runningCount, 1);
    assert.equal(groups[1].runningCount, 1);
    assert.equal(groups[1].totalCount, 2);
    // Inside a stack, running containers sort before exited ones.
    assert.deepEqual(
      groups[1].containers.map((c) => c.name),
      ['payments-db', 'payments-api'],
    );
    // Standalone keeps running before stopped.
    assert.deepEqual(
      groups[2].containers.map((c) => c.name),
      ['solo-live', 'solo-old'],
    );
  });

  it('extracts compose project from field first and falls back to label', () => {
    assert.equal(
      composeProjectOf({ compose_project: 'stack-a', labels: { 'com.docker.compose.project': 'stack-b' } }),
      'stack-a',
    );
    assert.equal(
      composeProjectOf({ compose_project: null, labels: { 'com.docker.compose.project': 'stack-b' } }),
      'stack-b',
    );
    assert.equal(composeProjectOf({ compose_project: '', labels: {} }), null);
  });

  it('picks remembered container, else first running (newest), else newest stopped', () => {
    const stoppedOld = makeContainer({ id: 's1', name: 'old', state: 'exited', created: 100 });
    const stoppedNew = makeContainer({ id: 's2', name: 'new', state: 'exited', created: 500 });
    const runningOld = makeContainer({ id: 'r1', name: 'run-old', state: 'running', created: 200 });
    const runningNew = makeContainer({ id: 'r2', name: 'run-new', state: 'running', created: 400 });

    assert.equal(pickInitialContainer([stoppedOld, stoppedNew, runningOld, runningNew]), 'r2');
    assert.equal(pickInitialContainer([stoppedOld, stoppedNew, runningOld, runningNew], 's1'), 's1');
    assert.equal(pickInitialContainer([stoppedOld, stoppedNew, runningOld, runningNew], 'gone'), 'r2');
    assert.equal(pickInitialContainer([stoppedOld, stoppedNew]), 's2');
    assert.equal(pickInitialContainer([]), null);
  });
});

describe('containers search and state filtering', () => {
  const sample: ContainerSummary[] = [
    makeContainer({
      id: 'c1',
      short_id: 'aaa111',
      name: 'billing-api',
      image: 'node:22-alpine',
      state: 'running',
      compose_project: 'billing',
      ports: [{ private_port: 3000, public_port: 8080, protocol: 'tcp' }],
    }),
    makeContainer({
      id: 'c2',
      short_id: 'bbb222',
      name: 'redis-cache',
      image: 'redis:7-alpine',
      state: 'paused',
      ports: [{ private_port: 6379, public_port: 6379, protocol: 'tcp' }],
    }),
    makeContainer({
      id: 'c3',
      short_id: 'ccc333',
      name: 'migrations',
      image: 'postgres:16',
      state: 'exited',
    }),
  ];

  it('filters by state bucket', () => {
    assert.deepEqual(filterContainers(sample, '', 'all').map((c) => c.id), ['c1', 'c2', 'c3']);
    assert.deepEqual(filterContainers(sample, '', 'running').map((c) => c.id), ['c1']);
    assert.deepEqual(filterContainers(sample, '', 'paused').map((c) => c.id), ['c2']);
    assert.deepEqual(filterContainers(sample, '', 'stopped').map((c) => c.id), ['c3']);
  });

  it('matches name, image, project, short_id, and published port', () => {
    assert.deepEqual(filterContainers(sample, 'billing').map((c) => c.id), ['c1']);
    assert.deepEqual(filterContainers(sample, 'redis:7').map((c) => c.id), ['c2']);
    assert.deepEqual(filterContainers(sample, '8080').map((c) => c.id), ['c1']);
    assert.deepEqual(filterContainers(sample, 'ccc333').map((c) => c.id), ['c3']);
  });
});

describe('env secret masking helpers', () => {
  it('relies on backend-provided secret and masked flags without duplicating regex heuristics', () => {
    assert.equal(maskEnvValue('hunter2', true, false), SECRET_MASK);
    assert.equal(maskEnvValue('hunter2', true, true), 'hunter2');
    assert.equal(maskEnvValue('production', false, false), 'production');

    const nonSecret: EnvEntry = { key: 'NODE_ENV', value: 'production', secret: false, masked: false };
    assert.deepEqual(displayEnvEntry(nonSecret, new Set()), {
      isSecret: false,
      isMasked: false,
      text: 'production',
    });

    const serverMasked: EnvEntry = { key: 'API_TOKEN', value: SECRET_MASK, secret: true, masked: true };
    const revealedSet = new Set(['API_TOKEN']);
    // Still masked if server has not returned the revealed value yet.
    assert.equal(displayEnvEntry(serverMasked, revealedSet).isMasked, true);

    const serverRevealed: EnvEntry = { key: 'API_TOKEN', value: 'tok_live_123', secret: true, masked: false };
    assert.deepEqual(displayEnvEntry(serverRevealed, new Set()), {
      isSecret: true,
      isMasked: true,
      text: SECRET_MASK,
    });
    assert.deepEqual(displayEnvEntry(serverRevealed, revealedSet), {
      isSecret: true,
      isMasked: false,
      text: 'tok_live_123',
    });
  });
});

describe('port formatting and URLs', () => {
  it('formats published, identical, UDP, and exposed-only ports', () => {
    assert.equal(formatPortMapping({ private_port: 80, public_port: 8080, protocol: 'tcp' }), '8080 → 80');
    assert.equal(formatPortMapping({ private_port: 5432, public_port: 5432, protocol: 'tcp' }), '5432');
    assert.equal(formatPortMapping({ private_port: 53, public_port: 5353, protocol: 'udp' }), '5353 → 53/udp');
    assert.equal(formatPortMapping({ private_port: 9000, public_port: null, protocol: 'tcp' }), '9000');
  });

  it('generates localhost clickable URLs for published TCP ports only', () => {
    assert.equal(portUrl({ ip: '0.0.0.0', private_port: 80, public_port: 8080, protocol: 'tcp' }), 'http://localhost:8080');
    assert.equal(portUrl({ ip: '127.0.0.1', private_port: 3000, public_port: 3000, protocol: 'tcp' }), 'http://127.0.0.1:3000');
    assert.equal(portUrl({ private_port: 53, public_port: 5353, protocol: 'udp' }), null);
    assert.equal(portUrl({ private_port: 80, public_port: null, protocol: 'tcp' }), null);
    assert.equal(
      portUrl({ private_port: 80, public_port: 8080, protocol: 'tcp', url: 'http://web.otto.localhost' }),
      'http://web.otto.localhost',
    );
  });

  it('deduplicates IPv4/IPv6 dual bindings and summarizes compactly', () => {
    const ports: PortMapping[] = [
      { ip: '0.0.0.0', private_port: 80, public_port: 8080, protocol: 'tcp' },
      { ip: '::', private_port: 80, public_port: 8080, protocol: 'tcp' },
      { ip: '0.0.0.0', private_port: 443, public_port: 8443, protocol: 'tcp' },
      { ip: '0.0.0.0', private_port: 9090, public_port: 9090, protocol: 'tcp' },
    ];
    assert.equal(dedupePorts(ports).length, 3);
    assert.equal(formatPortsSummary(ports, 2), '8080 → 80, 8443 → 443 +1');
  });
});

describe('run-modal parsers and resource filters', () => {
  it('parses port specs and rejects malformed entries', () => {
    const ok = parsePortSpecs('8080:80, 127.0.0.1:5432:5432/tcp\n5353:53/udp');
    assert.equal(ok.error, null);
    assert.deepEqual(ok.ports, [
      { host_ip: null, host_port: 8080, container_port: 80, protocol: 'tcp' },
      { host_ip: '127.0.0.1', host_port: 5432, container_port: 5432, protocol: 'tcp' },
      { host_ip: null, host_port: 5353, container_port: 53, protocol: 'udp' },
    ]);

    assert.ok(parsePortSpecs('99999:80').error);
    assert.ok(parsePortSpecs('8080:80/icmp').error);
  });

  it('parses KEY=VALUE env lines and quoted commands', () => {
    const envOk = parseEnvLines('# comment\nNODE_ENV=production\nURL=https://a=b&c=d\n\n');
    assert.equal(envOk.error, null);
    assert.deepEqual(envOk.env, ['NODE_ENV=production', 'URL=https://a=b&c=d']);
    assert.ok(parseEnvLines('MISSING_EQUALS').error);

    assert.deepEqual(parseCommandArgs('sh -c "echo hello world" \'arg 2\''), [
      'sh',
      '-c',
      'echo hello world',
      'arg 2',
    ]);
  });

  it('distinguishes partial totals and unknown filtered sizes from measured zeroes', () => {
    const unknown = [{}, { size_bytes: null }, { size_bytes: -1 }];
    const measured = [{ size_bytes: 1024 }, { size_bytes: 1024 }];
    assert.equal(volumeSizeLabel([...measured, ...unknown]), '2 KB (partial)');
    assert.equal(volumeSizeLabel(unknown), null);
    assert.equal(volumeSizeLabel(measured), '2 KB');
    assert.equal(volumeSizeLabel([{ size_bytes: 0 }]), '0 B');
  });

  it('filters logs, images, volumes, networks and maps status/engine labels', () => {
    const logs = [
      { stream: 'stdout', timestamp: '2026-11-19T10:00:00Z', text: 'server ready' },
      { stream: 'stderr', timestamp: '2026-11-19T10:00:01Z', text: 'connection refused' },
    ];
    assert.equal(filterLogLines(logs, 'refused', 'stderr').length, 1);
    assert.equal(filterLogLines(logs, 'refused', 'stdout').length, 0);
    assert.equal(formatLogsForCopy(logs, false), 'server ready\nconnection refused');

    const img: ImageSummary = {
      id: 'sha256:abcdef123456',
      short_id: 'abcdef123456',
      repo_tags: ['ghcr.io/org/app:v2.1'],
      repo_digests: [],
      created: 1_700_000_000,
      size_bytes: 12_000_000,
      containers: 1,
      dangling: false,
      in_use: true,
    };
    assert.deepEqual(imageDisplayName(img), { repo: 'ghcr.io/org/app', tag: 'v2.1' });
    assert.equal(filterImages([img], 'v2.1', false).length, 1);
    assert.equal(filterImages([img], '', true).length, 0);

    const vol: VolumeSummary = {
      name: 'pgdata',
      driver: 'local',
      mountpoint: '/var/lib/docker/volumes/pgdata/_data',
      scope: 'local',
      labels: {},
      in_use: false,
    };
    assert.equal(filterVolumes([vol], 'pg', true).length, 1);

    const net: NetworkSummary = {
      id: 'n1',
      short_id: 'n1',
      name: 'app_default',
      driver: 'bridge',
      scope: 'local',
      internal: false,
      attachable: true,
      built_in: false,
      subnet: '172.20.0.0/16',
      containers: [{ id: 'c1', name: 'api', ipv4_address: '172.20.0.2/16' }],
      labels: {},
    };
    assert.equal(filterNetworks([net], '172.20').length, 1);
    assert.equal(containerStateInfo('running').tone, 'ok');
    assert.equal(containerHealthInfo('unhealthy')?.tone, 'bad');
    assert.equal(engineKindLabel('kiri'), 'Kiri');
    assert.equal(engineKindLabel('orbstack'), 'OrbStack');

    const baseStatus: ContainersStatusResp = {
      available: false,
      error: 'connection refused',
      active_context: 'kiri',
      socket_path: '/Users/u/.kiri/run/docker.sock',
      engine_kind: 'kiri',
      containers_running: 0,
      containers_paused: 0,
      containers_stopped: 0,
      images_count: 0,
      docker_cli_available: true,
    };
    const installedStopped: RuntimeStatusResp = {
      runtime: 'kiri',
      installed: true,
      running: false,
      daemon_reachable: false,
      vm_state: 'stopped',
      socket_path: '/Users/u/.kiri/run/docker.sock',
      managed_by_otto: false,
      can_start: true,
      can_stop: false,
      guest_assets_present: true,
      log_path: '/Users/u/Library/Application Support/Otto/logs/kiri.log',
      entitlement_note: 'signed',
    };
    assert.equal(runtimeStateInfo(installedStopped).tone, 'warn');
    assert.equal(runtimeStateInfo({ ...installedStopped, vm_state: 'asleep' }).tone, 'info');
    assert.equal(runtimeStateInfo({ ...installedStopped, vm_state: 'running' }).live, true);
    assert.match(buildOfflineDetail(baseStatus, installedStopped), /Start the embedded Kiri runtime/);
    assert.match(
      buildOfflineDetail(baseStatus, {
        ...installedStopped,
        installed: false,
        can_start: false,
        can_install: true,
      }),
      /Install and start the embedded Kiri runtime in one click/,
    );
    assert.match(
      buildOfflineDetail(baseStatus, {
        ...installedStopped,
        installed: false,
        can_start: false,
        can_install: true,
        installing: true,
        install_progress: 'Downloading Kiri binary…',
      }),
      /Downloading Kiri binary…/,
    );
    assert.match(
      buildOfflineDetail(baseStatus, {
        ...installedStopped,
        installed: false,
        can_start: false,
        can_install: true,
        install_error: 'Checksum mismatch on archive',
      }),
      /Checksum mismatch on archive/,
    );
    assert.match(
      buildOfflineDetail(baseStatus, {
        ...installedStopped,
        installed: false,
        can_start: false,
        can_install: false,
        install_hint: 'Install Kiri via brew install kiri',
      }),
      /Install Kiri via brew install kiri/,
    );
  });
});

describe('containers ⌘K command builder', () => {
  it('registers tab, lifecycle, runtime, context switch, and running-container log commands', () => {
    const contexts: DockerContextInfo[] = [
      {
        name: 'desktop-linux',
        socket_path: '/Users/u/.docker/run/docker.sock',
        host: 'unix:///Users/u/.docker/run/docker.sock',
        engine_kind: 'docker_desktop',
        is_active: true,
        is_docker_default: true,
        reachable: true,
      },
      {
        name: 'colima',
        socket_path: '/Users/u/.colima/default/docker.sock',
        host: 'unix:///Users/u/.colima/default/docker.sock',
        engine_kind: 'colima',
        is_active: false,
        is_docker_default: false,
        reachable: true,
      },
    ];
    const runtime: RuntimeStatusResp = {
      runtime: 'kiri',
      installed: true,
      running: true,
      daemon_reachable: true,
      vm_state: 'running',
      socket_path: '/Users/u/.kiri/run/docker.sock',
      managed_by_otto: true,
      can_start: false,
      can_stop: true,
      guest_assets_present: true,
      log_path: '/tmp/kiri.log',
      entitlement_note: 'signed',
    };
    const cmds = buildContainerCommands({
      containers: [
        makeContainer({ id: 'c1', name: 'api', state: 'running' }),
        makeContainer({ id: 'c2', name: 'worker', state: 'exited' }),
      ],
      contexts,
      runtime,
      available: true,
      openTab: () => {},
      selectContainer: () => {},
      openRunModal: () => {},
      pullImage: () => {},
      refresh: () => {},
      systemPrune: () => {},
      selectContext: () => {},
      startRuntime: () => {},
      stopRuntime: () => {},
      restartRuntime: () => {},
    });
    const ids = cmds.map((c) => c.id);
    assert.ok(ids.includes('containers.run'));
    assert.ok(ids.includes('containers.pull'));
    assert.ok(ids.includes('containers.prune'));
    assert.ok(ids.includes('containers.runtime.restart'));
    assert.ok(ids.includes('containers.runtime.stop'));
    assert.ok(!ids.includes('containers.runtime.start'));
    assert.ok(ids.includes('containers.context.colima'));
    assert.ok(!ids.includes('containers.context.desktop-linux'));
    assert.ok(ids.includes('containers.open.c1'));
    assert.ok(ids.includes('containers.logs.c1'));
    assert.ok(ids.includes('containers.open.c2'));
    assert.ok(!ids.includes('containers.logs.c2'));
  });
});

// ── Stateful store & component behavioral tests ───────────────────────────────

describe('ContainersController behavioral flows', () => {
  class FakeApiError extends Error {
    status: number;
    constructor(status: number, message: string) {
      super(message);
      this.status = status;
    }
  }

  function loadController(
    apiOverrides: Record<string, unknown> = {},
    clientOverrides: Record<string, unknown> = {},
    confirmImpl?: (body: string, opts: unknown) => Promise<boolean>,
  ) {
    const remembered = new Map<string, string>();
    const toastCalls: string[] = [];
    const confirmCalls: Array<{ body: string; opts: unknown }> = [];
    const mod = loadSource(
      new URL('../src/modules/containers/containersStore.svelte.ts', import.meta.url),
      {
        '../../lib/api/containers': {
          containersApi: {
            status: async () => ({
              available: true,
              active_context: 'colima',
              socket_path: '/tmp/colima.sock',
              engine_kind: 'colima',
              containers_running: 1,
              containers_paused: 0,
              containers_stopped: 1,
              images_count: 2,
              docker_cli_available: true,
            }),
            contexts: async () => ({
              active_context: 'colima',
              active_socket: '/tmp/colima.sock',
              contexts: [],
            }),
            runtime: async () => null,
            list: async () => ({
              containers: [
                makeContainer({ id: 'c-stopped', name: 'db', state: 'exited', created: 200 }),
                makeContainer({ id: 'c-running', name: 'api', state: 'running', created: 100 }),
              ],
              stacks: [],
            }),
            preview: async () => ({ fingerprint: 'reviewed', rows: [{ kind: 'containers', id: 'web', name: 'web', owner: 'app', keep: null }] }),
            ...apiOverrides,
          },
        },
        '../../lib/api/client': {
          ApiError: FakeApiError,
          isAbortError: (e: unknown) => e instanceof Error && e.name === 'AbortError',
          postNdjsonStream: async () => {},
          ...clientOverrides,
        },
        '../../lib/confirm.svelte': {
          confirmer: {
            ask: async (body: string, opts: unknown) => {
              confirmCalls.push({ body, opts });
              return confirmImpl ? confirmImpl(body, opts) : true;
            },
            promptText: async () => null,
          },
        },
        '../../lib/toast.svelte': {
          toasts: {
            success: (t: string) => toastCalls.push(`ok:${t}`),
            info: (t: string) => toastCalls.push(`info:${t}`),
            warn: (t: string) => toastCalls.push(`warn:${t}`),
            error: (t: string) => toastCalls.push(`err:${t}`),
          },
        },
        '../../lib/toastError': { toastError: (t: string) => toastCalls.push(`err:${t}`) },
        '../../lib/plural': { plural: (n: number, s: string) => `${n} ${s}${n === 1 ? '' : 's'}` },
        '../../lib/lastSelection': {
          recallSelection: (k: string) => remembered.get(k) ?? null,
          rememberSelection: (k: string, v: string) => remembered.set(k, v),
        },
      },
      {},
      { relative: true },
    );
    return { ctrl: new mod.ContainersController(), remembered, toastCalls, confirmCalls };
  }

  it('rejects confirmation on a replacement engine and restores the original selection after reconnect', async () => {
    let engine = 'a';
    let removed = 0;
    const confirm = deferred<boolean>();
    const { ctrl, confirmCalls } = loadController({
      status: async () => ({ available: true, target: engine.repeat(64), active_context: engine, socket_path: '/' + engine, engine_kind: 'kiri' }),
      list: async () => ({ containers: ['db', 'web'].map((name) => makeContainer({ id: engine + '-' + name, name })) }),
      remove: async () => { removed++; },
    }, {}, () => confirm.promise);
    await ctrl.refreshActiveTab();
    ctrl.selectContainer('a-web', false);
    const operation = ctrl.handleContainerAction(ctrl.selectedContainer, 'remove');
    assert.match(confirmCalls[0].body, /a-web/);
    engine = 'b';
    await ctrl.refreshActiveTab();
    confirm.resolve(true);
    await operation;
    assert.equal(removed, 0);
    assert.equal(ctrl.selectedContainer.id, 'b-db');
    engine = 'a';
    await ctrl.refreshActiveTab();
    assert.equal(ctrl.selectedContainer.id, 'a-web');
  });

  it('does not begin a deferred prune review or stack recovery after leaving the page', async () => {
    const reads: string[] = [];
    const { ctrl, confirmCalls } = loadController({
      list: async () => ({ containers: [makeContainer({ compose_project: 'app', state: 'exited' })] }),
      preview: async () => { reads.push('preview'); return { rows: [] }; },
      logs: async () => { reads.push('logs'); return { lines: [] }; },
      start: async () => { reads.push('start'); },
    });
    await ctrl.refreshActiveTab();
    const review = ctrl.handleSystemPrune();
    const recovery = ctrl.handleStackAction('app', 'start');
    ctrl.dispose();
    await Promise.all([review, recovery]);
    assert.deepEqual(reads, []);
    assert.deepEqual(confirmCalls, []);
  });

  it('system prune retires old inventory reads even on inactive tabs', async () => {
    const old = deferred<any>();
    let reads = 0;
    const { ctrl } = loadController({
      listImages: async () => ++reads === 1 ? old.promise : { images: [] },
      apply: async () => ({ containers_deleted: [], images_deleted: ['img'], networks_deleted: [], volumes_deleted: [] }),
    });
    await ctrl.refreshActiveTab();
    const p = ctrl.loadImages();
    await ctrl.handleSystemPrune();
    old.resolve({ images: [{ id: 'img' }] });
    await p;
    ctrl.switchTab('images');
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(ctrl.images.length, 0);
    assert.equal(reads, 2);
  });

  it('a pending stack action from the old context does not lock the same project in a new one', async () => {
    const old = deferred<any>(), current = deferred<any>();
    let calls = 0;
    const { ctrl } = loadController({
      selectContext: async () => ({ contexts: [] }),
      stackStart: () => ++calls === 1 ? old.promise : current.promise,
    });
    const p = ctrl.handleStackAction('app', 'start');
    await new Promise((resolve) => setImmediate(resolve));
    await ctrl.handleSelectContext({ name: 'colima', socket_path: '/tmp/colima.sock' });
    assert.equal(ctrl.busyStacks.has('app'), false);
    const next = ctrl.handleStackAction('app', 'start');
    old.resolve({ failed: [], succeeded: [] });
    await p;
    assert.equal(ctrl.busyStacks.has('app'), true);
    current.resolve({ failed: [], succeeded: [] });
    await next;
    assert.equal(ctrl.busyStacks.has('app'), false);
  });

  it('stopping a container or stack refreshes network membership on return', async () => {
    for (const stack of [true, false]) {
      let stopped = false;
      const { ctrl } = loadController({
        listNetworks: async () => ({ networks: [{ containers: stopped ? [] : ['web'] }] }),
        stop: () => { stopped = true; }, stackStop: () => { stopped = true; return { failed: [], succeeded: ['web'] }; },
      });
      await ctrl.refreshActiveTab();
      await ctrl.loadNetworks();
      if (stack) await ctrl.handleStackAction('app', 'stop');
      else await ctrl.handleContainerAction(ctrl.containers[1], 'stop');
      ctrl.switchTab('networks');
      await new Promise((resolve) => setImmediate(resolve));
      assert.equal(ctrl.networks[0].containers.length, 0);
    }
  });

  it('does not report image pull success when the stream ends without a terminal frame', async () => {
    const { ctrl, toastCalls } = loadController({ listImages: async () => ({ images: [] }) }, {
      postNdjsonStream: async (_path: string, _body: unknown, emit: (event: object) => void) =>
        emit({ phase: 'progress', status: 'Downloading' }),
    });
    await ctrl.startImagePull('app');
    assert.equal(ctrl.pullJob.status, 'error');
    assert.equal(ctrl.pulling, false);
    assert.ok(!toastCalls.includes('ok:Image pulled'));
  });

  it('a delayed old-engine pull failure cannot replace the new engine’s job or release its busy state', async () => {
    const first = deferred<any>(), second = deferred<any>();
    let n = 0;
    const { ctrl } = loadController({
      selectContext: async () => ({ contexts: [] }), pullImage: () => first.promise,
    }, { postNdjsonStream: async () => {
      if (++n === 1) throw new FakeApiError(404, 'missing stream');
      return second.promise;
    } });
    const p = ctrl.startImagePull('old');
    await new Promise((resolve) => setImmediate(resolve));
    await ctrl.handleSelectContext({ name: 'colima', socket_path: '/tmp/colima.sock' });
    const next = ctrl.startImagePull('new');
    first.reject(new Error('old error'));
    await p;
    assert.equal(ctrl.pullJob.status, 'running');
    assert.equal(ctrl.pulling, true);
    second.resolve(null);
    await next;
  });

  it('cancel before a stream 404 prevents a legacy image pull retry', async () => {
    const first = deferred<any>();
    let retries = 0;
    const { ctrl } = loadController({
      pullImage: async () => { retries++; return { reference: 'image' }; }, listImages: async () => ({ images: [] }),
    }, { postNdjsonStream: () => first.promise });
    const p = ctrl.startImagePull('image');
    ctrl.cancelImagePull();
    first.reject(new FakeApiError(404, 'missing stream'));
    await p;
    assert.equal(retries, 0);
    assert.equal(ctrl.pullJob.status, 'canceled');
  });

  it('container removal invalidates cached usage and retires older volume reads', async () => {
    const old = deferred<any>();
    let reads = 0;
    const { ctrl } = loadController({
      listVolumes: async () => ++reads === 1 ? old.promise : { volumes: [{ name: 'data', ref_count: 0 }] },
      listImages: async () => ({ images: [] }), listNetworks: async () => ({ networks: [] }),
      remove: async () => {},
    });
    await ctrl.refreshActiveTab();
    await Promise.all([ctrl.loadImages(), ctrl.loadNetworks()]);
    const pending = ctrl.loadVolumes();
    await ctrl.handleContainerAction(ctrl.containers[0], 'remove');
    old.resolve({ volumes: [{ name: 'data', ref_count: 1 }] });
    await pending;
    ctrl.switchTab('volumes');
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(ctrl.volumes[0].ref_count, 0);
    assert.equal(ctrl.imagesLoaded, false);
    assert.equal(ctrl.networksLoaded, false);
  });

  it('a status-only read from the old engine cannot undo a context switch', async () => {
    const old = deferred<any>();
    let n = 0;
    const { ctrl } = loadController({
      status: () => ++n === 1 ? old.promise : { available: true, active_context: 'new', socket_path: '/new' },
      selectContext: async () => ({ contexts: [] }),
    });
    const pending = ctrl.refreshStatusOnly();
    await ctrl.handleSelectContext({ name: 'new', socket_path: '/new' });
    old.resolve({ available: true, active_context: 'old', socket_path: '/old' });
    await pending;
    assert.equal(ctrl.status.active_context, 'new');
    assert.equal(ctrl.selectedId, 'c-running');
  });

  it('does not label new-engine inventory with old-engine status after a failed switch refresh', async () => {
    let switched = false;
    const { ctrl } = loadController({
      status: async () => {
        if (switched) throw new Error('status failed');
        return { available: true, active_context: 'old', socket_path: '/old' };
      },
      selectContext: async () => { switched = true; return { contexts: [] }; },
    });
    await ctrl.refreshActiveTab();
    await ctrl.handleSelectContext({ name: 'new', socket_path: '/new' });
    assert.equal(ctrl.status, null);
    assert.match(ctrl.statusError, /status failed/);
    assert.equal(ctrl.containers.length, 0);
  });

  it('pruning on another tab invalidates the list of stopped containers', async () => {
    let pruned = false;
    const { ctrl } = loadController({
      list: async () => ({ containers: pruned ? [] : [makeContainer({ state: 'exited' })] }),
      listImages: async () => ({ images: [] }),
      apply: async () => {
        pruned = true;
        return { containers_deleted: ['web'], images_deleted: [], networks_deleted: [], volumes_deleted: [] };
      },
    });
    await ctrl.refreshActiveTab();
    assert.equal(ctrl.containers.length, 1);
    ctrl.switchTab('images');
    await ctrl.handleSystemPrune();
    ctrl.switchTab('containers');
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(ctrl.containers.length, 0);
    assert.equal(ctrl.selectedId, null);
  });

  it('loads status/containers, picks running container initially, and ignores stale boot responses', async () => {
    const firstStatus = deferred<ContainersStatusResp>();
    const secondStatus = deferred<ContainersStatusResp>();
    let calls = 0;
    const { ctrl, remembered } = loadController({
      status: () => (++calls === 1 ? firstStatus.promise : secondStatus.promise),
    });

    const p1 = ctrl.loadStatusAndContexts();
    const p2 = ctrl.loadStatusAndContexts();

    secondStatus.resolve({
      available: true,
      active_context: 'kiri',
      socket_path: '/tmp/kiri.sock',
      engine_kind: 'kiri',
      containers_running: 1,
      containers_paused: 0,
      containers_stopped: 0,
      images_count: 1,
      docker_cli_available: true,
    });
    assert.equal(await p2, true);
    assert.equal(ctrl.status?.active_context, 'kiri');

    // Stale first response must not overwrite the newer status.
    firstStatus.resolve({
      available: false,
      active_context: 'stale',
      socket_path: '/tmp/stale.sock',
      engine_kind: 'unknown',
      containers_running: 0,
      containers_paused: 0,
      containers_stopped: 0,
      images_count: 0,
      docker_cli_available: false,
    });
    assert.equal(await p1, false);
    assert.equal(ctrl.status?.active_context, 'kiri');

    await ctrl.loadContainers();
    assert.equal(ctrl.selectedId, 'c-running');
    assert.equal(remembered.get('containers.selected'), 'c-running');
    assert.equal(ctrl.containersError, null);
  });

  it('surfaces 404 as unavailable and list errors inline', async () => {
    const { ctrl } = loadController({
      status: async () => {
        throw new FakeApiError(404, 'Not Found');
      },
      list: async () => {
        throw new Error('socket closed');
      },
    });

    assert.equal(await ctrl.loadStatusAndContexts(), false);
    assert.equal(ctrl.unavailable, true);
    assert.equal(ctrl.statusError, null);

    await ctrl.loadContainers();
    assert.ok(ctrl.containersError?.includes('socket closed'));
    assert.equal(ctrl.containersLoading, false);
  });

  it('refreshes active inventory concurrently without waiting for status/contexts/runtime when connected', async () => {
    const statusGate = deferred<ContainersStatusResp>();
    let listCalls = 0;
    let statusCalls = 0;
    const { ctrl } = loadController({
      status: () => {
        statusCalls += 1;
        if (statusCalls === 1) {
          return Promise.resolve({
            available: true,
            active_context: 'kiri',
            socket_path: '/tmp/kiri.sock',
            engine_kind: 'kiri',
            containers_running: 1,
            containers_paused: 0,
            containers_stopped: 0,
            images_count: 1,
            docker_cli_available: true,
          });
        }
        return statusGate.promise;
      },
      list: async () => {
        listCalls += 1;
        return { containers: [makeContainer({ id: 'c1', name: 'api' })], stacks: [] };
      },
    });

    await ctrl.refreshActiveTab();
    assert.equal(listCalls, 1);

    // Second refresh when already connected must start list immediately while status is still pending.
    const pendingRefresh = ctrl.refreshActiveTab();
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(listCalls, 2);

    statusGate.resolve({
      available: true,
      active_context: 'kiri',
      socket_path: '/tmp/kiri.sock',
      engine_kind: 'kiri',
      containers_running: 1,
      containers_paused: 0,
      containers_stopped: 0,
      images_count: 1,
      docker_cli_available: true,
    });
    await pendingRefresh;
  });

  it('confirms stop/restart/stack-restart and refreshes after partial system prune failures', async () => {
    let stopCalls = 0;
    let listCalls = 0;
    const { ctrl, toastCalls, confirmCalls } = loadController(
      {
        stop: async () => {
          stopCalls += 1;
        },
        list: async () => {
          listCalls += 1;
          return {
            containers: [
              makeContainer({ id: 'c1', name: 'web', state: 'running', compose_project: 'shop' }),
              makeContainer({ id: 'c2', name: 'worker', state: 'exited', compose_project: 'shop' }),
            ],
            stacks: [],
          };
        },
        apply: async () => ({
          containers_deleted: ['old-1'],
          images_deleted: [],
          networks_deleted: ['stale'],
          volumes_deleted: [],
          space_reclaimed_bytes: 2048,
          errors: [{ phase: 'images', error: 'disk busy' }],
        }),
      },
      {},
      async (body) => !body.includes('Stop container'),
    );

    await ctrl.refreshActiveTab();
    // Declined stop confirmation must NOT dispatch stop.
    await ctrl.handleContainerAction(ctrl.containers[0], 'stop');
    assert.equal(stopCalls, 0);
    assert.ok(confirmCalls.some((c) => c.body.includes('Stop container “web”')));

    // Partial system prune reports warning AND refreshes active inventory.
    const beforePruneLists = listCalls;
    await ctrl.handleSystemPrune();
    assert.ok(toastCalls.some((t) => t.startsWith('warn:System prune partially completed')));
    assert.ok(listCalls > beforePruneLists);
  });
});

describe('ContainerTerminalTab openShell race and closeShell teardown recovery', () => {
  it('discards stale exec session when containerId switches and keeps sessionId on failed closeShell for retry', async () => {
    const execA = deferred<{ id: string }>();
    const execB = deferred<{ id: string }>();
    const deletedSessions: string[] = [];
    let failNextDelete = false;
    class FakeApiError extends Error {
      status: number;
      constructor(status: number, message: string) {
        super(message);
        this.status = status;
      }
    }

    const state = componentFunctions(
      new URL('../src/modules/containers/ContainerTerminalTab.svelte', import.meta.url),
      ['openShell', 'closeShell'],
      {
        containerId: 'container-A',
        running: true,
        sessionId: null as string | null,
        status: null as string | null,
        opening: false,
        closing: false,
        error: '',
        closeError: '',
        customCommand: '',
        openSeq: 0,
        ApiError: FakeApiError,
        ws: { currentId: 'ws-1' },
        NO_WORKSPACE: 'No workspace selected',
        parseCommandArgs,
        loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
        containersApi: {
          exec: (id: string) => (id === 'container-A' ? execA.promise : execB.promise),
        },
        api: {
          del: async (path: string) => {
            deletedSessions.push(path);
            if (failNextDelete) {
              failNextDelete = false;
              throw new Error('daemon timeout');
            }
          },
        },
      },
    );

    const openA = state.openShell();
    assert.equal(state.opening, true);

    // Simulate switching to Container B ($effect cleanup increments openSeq and resets state).
    state.openSeq += 1;
    state.containerId = 'container-B';
    state.opening = false;
    state.error = '';
    state.customCommand = '';

    // Container A's exec resolves late: must NOT mount in Container B's tab and MUST delete sess-A.
    execA.resolve({ id: 'sess-A' });
    await openA;
    assert.equal(state.sessionId, null);
    assert.deepEqual(deletedSessions, ['/sessions/sess-A']);

    // Opening a shell on Container B succeeds cleanly.
    const openB = state.openShell();
    execB.resolve({ id: 'sess-B' });
    await openB;
    assert.equal(state.sessionId, 'sess-B');
    assert.equal(state.opening, false);

    // Failed explicit closeShell keeps sessionId intact and surfaces closeError for retry.
    failNextDelete = true;
    assert.equal(await state.closeShell(), false);
    assert.equal(state.sessionId, 'sess-B');
    assert.equal(state.closing, false);
    assert.match(state.closeError, /daemon timeout/);

    // Retrying closeShell succeeds and clears sessionId + error.
    assert.equal(await state.closeShell(), true);
    assert.equal(state.sessionId, null);
    assert.equal(state.closeError, '');
  });
});

describe('ContainerDetail single-key secret reveal and discard', () => {
  function makeDetail(id: string, secretValue: string, masked: boolean): ContainerDetail {
    return {
      id,
      short_id: id.slice(0, 12),
      name: id,
      image: 'nginx:alpine',
      image_id: 'sha256:111',
      created: '2026-11-19T00:00:00Z',
      state: 'running',
      status: 'running',
      running: true,
      paused: false,
      restarting: false,
      oom_killed: false,
      pid: 100,
      exit_code: 0,
      restart_policy: 'no',
      entrypoint: [],
      cmd: [],
      working_dir: '/',
      hostname: id,
      ports: [],
      env: [
        { key: 'DB_PASSWORD', value: secretValue, secret: true, masked },
        { key: 'OTHER_SECRET', value: SECRET_MASK, secret: true, masked: true },
      ],
      mounts: [],
      networks: [],
      labels: {},
    };
  }

  it('requests a single key, never stores plaintext on detail, ignores stale switches, and discards on hide', async () => {
    const revealA = deferred<ContainerDetail>();
    const revealB = deferred<ContainerDetail>();
    const revealCalls: Array<{ path: string; body: unknown }> = [];

    const state = componentFunctions(
      new URL('../src/modules/containers/ContainerDetail.svelte', import.meta.url),
      ['clearRevealTimer', 'clearRevealedSecrets', 'toggleSecret'],
      {
        SECRET_REVEAL_TTL_MS: 60_000,
        container: makeContainer({ id: 'container-A', name: 'a' }),
        detail: makeDetail('container-A', SECRET_MASK, true),
        revealingSecret: false,
        revealedValues: new Map<string, string>(),
        revealTimers: new Map<string, ReturnType<typeof setTimeout>>(),
        loadSeq: 1,
        secretSeq: 0,
        tab: 'overview',
        toastError: () => {},
        api: {
          post: (path: string, body: unknown) => {
            revealCalls.push({ path, body });
            return path.includes('container-A') ? revealA.promise : revealB.promise;
          },
        },
      },
    );

    const pendingA = state.toggleSecret('DB_PASSWORD');
    assert.equal(state.revealingSecret, true);
    assert.equal(revealCalls.length, 1);
    assert.equal(revealCalls[0].path, '/containers/container-A/secrets/reveal');
    assert.equal((revealCalls[0].body as { key: string }).key, 'DB_PASSWORD');

    // Switch to Container B before revealA completes.
    state.container = makeContainer({ id: 'container-B', name: 'b' });
    state.detail = makeDetail('container-B', SECRET_MASK, true);
    state.clearRevealedSecrets();
    state.loadSeq += 1;

    revealA.resolve(makeDetail('container-A', 'secret-A', false));
    await pendingA;
    assert.equal(state.detail.id, 'container-B');
    assert.equal(state.revealedValues.size, 0);

    // Reveal DB_PASSWORD on Container B: detail stays masked, ONLY DB_PASSWORD is held in revealedValues.
    const pendingB = state.toggleSecret('DB_PASSWORD');
    revealB.resolve(makeDetail('container-B', 'secret-B', false));
    await pendingB;
    assert.equal(state.detail.env[0].value, SECRET_MASK);
    assert.equal(state.revealedValues.get('DB_PASSWORD'), 'secret-B');
    assert.equal(state.revealedValues.has('OTHER_SECRET'), false);
    assert.equal(state.revealingSecret, false);

    // Toggling off immediately discards plaintext from browser state.
    await state.toggleSecret('DB_PASSWORD');
    assert.equal(state.revealedValues.size, 0);
    state.clearRevealedSecrets();
  });
});

describe('RunContainerModal initialImage seeding and clearing', () => {
  it('seeds image from initialImage once without re-filling when the user clears the input', async () => {
    const runCalls: unknown[] = [];
    const state = componentFunctions(
      new URL('../src/modules/containers/RunContainerModal.svelte', import.meta.url),
      ['syncInitialImage', 'clearError', 'submit'],
      {
        image: 'nginx:alpine',
        seededInitialImage: 'nginx:alpine',
        contextKey: 'local::/docker.sock', alive: true,
        name: '',
        portsText: '',
        envText: '',
        commandText: '',
        volumesText: '',
        workingDir: '',
        restartPolicy: 'no',
        autoRemove: false,
        pullIfMissing: true,
        submitting: false,
        fieldErrors: {} as Record<string, string>,
        parsePortSpecs,
        parseEnvLines,
        parseCommandArgsResult,
        containersApi: {
          status: async () => ({ available: true, active_context: 'local', socket_path: '/docker.sock' }),
          run: async (body: unknown) => {
            runCalls.push(body);
            return { id: 'c1234567890ab', short_id: 'c1234567890a', warnings: [] };
          },
        },
        toasts: { success: () => {}, warn: () => {} },
        toastError: () => {},
        oncreated: () => {},
      },
    );

    // User clears the Image input: syncing with the unchanged initialImage must NOT re-fill it.
    state.image = '';
    state.syncInitialImage('nginx:alpine');
    assert.equal(state.image, '');

    // Submitting with cleared image produces an inline error instead of running the old initialImage.
    await state.submit();
    assert.ok(state.fieldErrors.image);
    assert.equal(runCalls.length, 0);

    // If parent explicitly updates initialImage to a new image, it seeds once and submits cleanly.
    state.syncInitialImage('postgres:16');
    assert.equal(state.image, 'postgres:16');
    state.clearError('image');
    await state.submit();
    assert.equal(runCalls.length, 1);
    assert.equal((runCalls[0] as { image: string }).image, 'postgres:16');

    // Submitting with malformed quoted command sets inline fieldErrors.command without throwing.
    state.commandText = 'sh -c "unterminated';
    await state.submit();
    assert.match(state.fieldErrors.command ?? '', /unterminated double quote/i);
    assert.equal(runCalls.length, 1);
    state.commandText = '';
    state.clearError('command');
    assert.equal(state.fieldErrors.command, undefined);
  });

  it('preserves explicit empty quoted args and rejects unterminated quotes (UX #86)', () => {
    assert.deepEqual(parseCommandArgs('echo "" next'), ['echo', '', 'next']);
    assert.deepEqual(parseCommandArgs("echo '' next"), ['echo', '', 'next']);
    assert.deepEqual(parseCommandArgs('"" \'\''), ['', '']);
    assert.deepEqual(parseCommandArgs('foo""bar'), ['foobar']);
    assert.deepEqual(parseCommandArgs('   '), []);
    assert.deepEqual(parseCommandArgs('echo \\ '), ['echo', ' ']);

    const badDouble = parseCommandArgsResult('echo "unterminated');
    assert.match(badDouble.error ?? '', /unterminated double quote/i);
    assert.deepEqual(badDouble.args, []);
    assert.throws(() => parseCommandArgs('echo "unterminated'), /unterminated double quote/i);

    const badSingle = parseCommandArgsResult("echo 'unterminated");
    assert.match(badSingle.error ?? '', /unterminated single quote/i);
    assert.throws(() => parseCommandArgs("echo 'unterminated"), /unterminated single quote/i);

    const badEscape = parseCommandArgsResult('echo trailing\\');
    assert.match(badEscape.error ?? '', /trailing backslash/i);
    assert.throws(() => parseCommandArgs('echo trailing\\'), /trailing backslash/i);
  });

  it('extracts incremental log deltas with overlap dedup and burst gap detection (M07 / UX #87)', () => {
    const existing = [
      { stream: 'stdout', timestamp: '2026-01-01T00:00:01.100000000Z', text: 'line-1' },
      { stream: 'stdout', timestamp: '2026-01-01T00:00:02.200000000Z', text: 'line-2' },
      { stream: 'stdout', timestamp: '2026-01-01T00:00:02.500000000Z', text: 'line-3' },
    ];
    const sinceSec = lastLogSinceSeconds(existing);
    assert.equal(sinceSec, Math.floor(Date.parse('2026-01-01T00:00:02.500000000Z') / 1000));

    // Quiet poll returning only the overlapping second produces zero new lines and no gap.
    const quiet = extractIncrementalLogLines(existing, existing.slice(1), sinceSec!, 200, false);
    assert.deepEqual(quiet, { added: [], gap: false });

    // Normal incremental poll strips overlapping suffix and returns only new lines.
    const nextLine = { stream: 'stdout', timestamp: '2026-01-01T00:00:03.000000000Z', text: 'line-4' };
    const inc = extractIncrementalLogLines(existing, [...existing.slice(1), nextLine], sinceSec!, 200, false);
    assert.deepEqual(inc, { added: [nextLine], gap: false });

    // Burst exceeding tail cap (backend marks truncated=true and overlap fell off window).
    const burst = [
      { stream: 'stdout', timestamp: '2026-01-01T00:00:04.100000000Z', text: 'burst-99' },
      { stream: 'stdout', timestamp: '2026-01-01T00:00:04.200000000Z', text: 'burst-100' },
    ];
    const gapped = extractIncrementalLogLines(existing, burst, sinceSec!, 2, true);
    assert.equal(gapped.gap, true);
    assert.deepEqual(gapped.added, burst);

    // Silence after a >tail burst returns the exact same truncated tail again:
    // added === 0 and overlap matched, so MUST NOT invent repeated false gaps.
    const silentAfterBurst = extractIncrementalLogLines(existing, existing.slice(1), sinceSec!, 2, true);
    assert.deepEqual(silentAfterBurst, { added: [], gap: false });

    // One newer line arriving in the same truncated second still overlaps the tail cleanly: no gap.
    const sameSecLine = { stream: 'stdout', timestamp: '2026-01-01T00:00:02.900000000Z', text: 'line-3b' };
    const sameSecOverlap = extractIncrementalLogLines(existing, [existing[2], sameSecLine], sinceSec!, 2, true);
    assert.deepEqual(sameSecOverlap, { added: [sameSecLine], gap: false });
  });
});

describe('containers perf, retention, full-stack scope, and usage-unknown helpers', () => {
  it('preserves full-stack counts under filters and flattens open stacks for virtualization', () => {
    const all: ContainerSummary[] = [
      makeContainer({ id: '1', name: 'app-web', state: 'running', compose_project: 'app' }),
      makeContainer({ id: '2', name: 'app-worker', state: 'exited', compose_project: 'app' }),
      makeContainer({ id: '3', name: 'app-db', state: 'running', compose_project: 'app' }),
    ];
    const indexed = indexContainers(all);
    const fullStats = computeStackStats(all);
    assert.deepEqual(fullStats.get('app'), { running: 2, total: 3 });

    // Filter to running only: filtered group has 2/2, but full stack is 2/3 so Start remains enabled.
    const filtered = filterIndexedContainers(indexed, '', 'running').map((i) => i.container);
    const groups = groupContainersByProject(filtered);
    const flat = flattenContainerGroups(groups, {}, fullStats);
    assert.equal(flat.length, 3); // 1 group header + 2 running rows
    assert.equal(flat[0].kind, 'group');
    if (flat[0].kind === 'group') {
      assert.equal(flat[0].group.totalCount, 2);
      assert.equal(flat[0].fullRunning, 2);
      assert.equal(flat[0].fullTotal, 3);
      assert.equal(flat[0].isFiltered, true);
    }

    // Collapsing hides child rows from flattened virtual list.
    const folded = flattenContainerGroups(groups, { 'stack:app': true }, fullStats);
    assert.equal(folded.length, 1);
  });

  it('enforces per-line and total retained byte budgets and matches large near-identical bursts in linear time', () => {
    const clamped = clampLogLineText('x'.repeat(20_000), 100);
    assert.equal(clamped.clamped, true);
    assert.ok(clamped.text.length < 130);

    const bigLines = Array.from({ length: 20 }, (_, i) => ({
      stream: 'stdout',
      timestamp: `2026-01-01T00:00:${String(i).padStart(2, '0')}.000Z`,
      text: `row-${i}-${'a'.repeat(500)}`,
    }));
    const bounded = enforceLogRetentionBudget(bigLines, 5000, 4096);
    assert.equal(bounded.trimmedByBytes, true);
    assert.ok(bounded.lines.length < bigLines.length);
    assert.ok(bounded.lines.at(-1)?.text.startsWith('row-19-'));

    // Adversarial near-matching 3,000-line burst: linear KMP completes swiftly and matches exact suffix.
    const ts = '2026-01-01T00:00:05.000000000Z';
    const sinceSec = Math.floor(Date.parse(ts) / 1000);
    const existing = Array.from({ length: 3000 }, () => ({ stream: 'stdout', timestamp: ts, text: 'repeat' }));
    existing[2999] = { stream: 'stdout', timestamp: ts, text: 'marker' };
    const incoming = [
      ...existing.slice(1500),
      { stream: 'stdout', timestamp: '2026-01-01T00:00:06.000000000Z', text: 'fresh' },
    ];
    const t0 = performance.now();
    const res = extractIncrementalLogLines(existing, incoming, sinceSec, 5000, false);
    const elapsedMs = performance.now() - t0;
    assert.equal(res.gap, false);
    assert.equal(res.added.length, 1);
    assert.equal(res.added[0].text, 'fresh');
    assert.ok(elapsedMs < 500, `expected linear overlap matching, took ${elapsedMs.toFixed(1)}ms`);
  });

  it('paginates resource tables cleanly, distinguishes unknown usage, and updates pull progress', () => {
    const page2 = paginateItems(Array.from({ length: 120 }, (_, i) => i), 2, 50);
    assert.equal(page2.page, 2);
    assert.equal(page2.pageCount, 3);
    assert.equal(page2.start, 51);
    assert.equal(page2.end, 100);
    assert.equal(page2.items.length, 50);
    assert.equal(paginateItems([1, 2], 9, 50).page, 1);

    const unknownVol: VolumeSummary & { usage_unknown?: boolean } = {
      name: 'mystery',
      driver: 'local',
      mountpoint: '/data',
      scope: 'local',
      labels: {},
      in_use: false,
      usage_unknown: true,
    };
    assert.equal(volumeUsageState(unknownVol), 'unknown');
    assert.equal(filterVolumes([unknownVol], '', true).length, 0);

    const unknownImg: ImageSummary & { usage_unknown?: boolean } = {
      id: 'sha256:u1',
      short_id: 'u1',
      repo_tags: ['app:1'],
      repo_digests: [],
      created: 1,
      size_bytes: 100,
      containers: -1,
      dangling: false,
      in_use: false,
      usage_unknown: true,
    };
    assert.equal(imageUsageState(unknownImg), 'unknown');

    assert.ok(containerActionConfirm({ name: 'api', state: 'running' }, 'stop', 'Kiri')?.danger);
    assert.ok(containerActionConfirm({ name: 'api', state: 'running' }, 'restart', 'Kiri')?.danger);
    assert.match(
      stackActionConfirm('shop', 'restart', 'Kiri', { running: 2, total: 4 })?.body ?? '',
      /4 containers \(2 running\)/,
    );

    let job: ImagePullJob = {
      reference: 'alpine:3.20',
      status: 'running',
      summary: 'Connecting…',
      layers: {},
      digest: null,
      error: null,
      events: [],
    };
    job = applyPullStreamEvent(job, {
      phase: 'progress',
      reference: 'alpine:3.20',
      id: 'abc123',
      status: 'Downloading',
      current: 50,
      total: 100,
    });
    assert.equal(job.layers['abc123'].status, 'Downloading');
    const done = applyPullStreamEvent(job, {
      phase: 'done',
      reference: 'alpine:3.20',
      status: 'Pulled',
      digest: 'sha256:deadbeef',
    });
    assert.equal(done.status, 'done');
    assert.equal(done.digest, 'sha256:deadbeef');
  });
});
