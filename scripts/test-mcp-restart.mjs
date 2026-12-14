#!/usr/bin/env node
// OTTO_E2E_BIN="$PWD/target/debug/ottod" node scripts/test-mcp-restart.mjs
// Two real stdio bridges and a disposable catalog on an ephemeral loopback
// port. No live daemon, agent, user config, tool calls or installed profiles.
// --lifecycle adds pipe and exit evidence and replaces only a temporary copy
// of the same build. It cannot establish native desktop upgrade behavior.
// --long-outage keeps the simulated outage open past the first-minute backoff.
// --independent uses two separate loopback catalogs. Both clients own local
// stdio helpers. This mode does not simulate or use a direct LAN client.
// --idle replaces the local boot marker while neither owner sends a request.
// --owners separates a disposable window from the client process that owns
// the helper. Only an explicit client action may replace a terminated helper.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { constants, copyFileSync, mkdtempSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { isAbsolute, join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const binary = process.env.OTTO_E2E_BIN;
assert.ok(binary && isAbsolute(binary), 'Set OTTO_E2E_BIN to the rebuilt absolute ottod path');
const home = mkdtempSync(join(tmpdir(), 'otto-mcp-restart-'));
const bridges = [];
const local = { port: 0, status: 200, reads: 0 };
const peer = { port: 0, status: 200, reads: 0 };
let requests = 0;
let unexpected = 0;
const independent = process.argv.includes('--independent');
const idle = process.argv.includes('--idle');
const ownerChild = process.argv.includes('--fixture-owner');
const longOutage = process.argv.includes('--long-outage');
const lifecycle = longOutage || ownerChild || process.argv.includes('--lifecycle');
const extended = lifecycle || process.argv.includes('--extended');
const launcher = lifecycle ? join(home, 'fixture-ottod') : binary;
const timeline = [];
const outcomes = [];
const origin = performance.now();
const note = (event, fields = {}) => timeline.push({
  event, ms: Math.round(performance.now() - origin),
  ...(ownerChild ? { catalogReads: requests } : {}), ...fields,
});

async function start(host = local) {
  const server = createServer((req, res) => {
    const route = req.url.split('?')[0];
    const reply = route === '/api/v1/mcp/otto-server/enabled' ? { enabled: ['otto.security_review_status'] }
      : route === '/api/v1/mcp/gateway/tools' ? { tools: host.generation ? [{
        name: 'mcp__fixture__sample', description: 'Generation ' + host.generation, inputSchema: { type: 'object' },
      }] : [] } : null;
    if (!reply || req.method !== 'GET') {
      unexpected++;
      res.writeHead(404).end();
      return;
    }
    requests++;
    host.reads++;
    if (host.status !== 200) {
      res.writeHead(host.status).end();
      return;
    }
    res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(reply));
  });
  host.server = server;
  server.listen(host.port, '127.0.0.1');
  await once(server, 'listening');
  host.port = server.address().port;
}

async function stop(host = local) {
  const { server } = host;
  if (!server?.listening) return;
  const closed = once(server, 'close');
  server.close();
  server.closeAllConnections();
  await closed;
}

async function bounded(promise, label, timeout = 10_000) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error('Timed out waiting for ' + label)), timeout);
    })]);
  } finally { clearTimeout(timer); }
}

function bridge(mode, generation = 1, host = local) {
  function observe(event, fields = {}) {
    if (lifecycle || independent) outcomes.push({ mode, generation, event, ms: Math.round(performance.now() - origin), ...fields });
  }
  const args = ['mcp-tools'];
  const env = { HOME: home };
  if (idle) Object.assign(env, { OTTO_DATA_DIR: home, OTTO_PORT: String(host.port) });
  const base = 'http://127.0.0.1:' + host.port;
  if (mode === 'env') {
    Object.assign(env, { OTTO_MCP_BASE: base, OTTO_MCP_TOKEN: 'fixture', OTTO_WORKSPACE_ID: 'sample' });
  } else {
    const path = join(home, 'fixture.json');
    writeFileSync(path, JSON.stringify({ base, token: 'fixture', workspace_id: 'sample' }), { mode: 0o600 });
    args.push('--config', path);
  }
  const child = spawn(launcher, args, { cwd: home, env, stdio: ['pipe', 'pipe', 'ignore'] });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const exit = once(child, 'exit');
  const pipes = (lifecycle || independent) && Promise.all([once(child.stdin, 'close'), once(child.stdout, 'end'), once(child, 'close')]);
  let id = 0;
  async function next(label, timeout) {
    const line = await bounded(lines.next(), mode + ' ' + label, timeout);
    assert.equal(line.done, false, mode + ' bridge exited while waiting for ' + label);
    return JSON.parse(line.value);
  }
  async function request(method, params = {}) {
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params }) + '\n');
    const response = await next(method);
    assert.equal(response.id, id, mode + ' unexpected response to ' + method);
    assert.ok(response.result);
    return response.result;
  }
  return {
    child, exit,
    async alive(event) {
      await this.ping();
      assert.equal(child.exitCode, null);
      assert.equal(child.signalCode, null);
      assert.ok(child.stdin.writable && child.stdout.readable);
      observe(event, { pingAnswered: true, running: true, stdinWritable: true, stdoutReadable: true });
    },
    async closed(signal) {
      const [code, cause] = await bounded(exit, mode + ' bridge exit');
      assert.deepEqual([code, cause], signal ? [null, signal] : [0, null]);
      if (!pipes) return;
      await bounded(pipes, mode + ' stdio close');
      await this.expectEOF();
      observe('closed', { code, signal: cause, stdinClosed: true, stdoutEOF: true });
    },
    async expectEOF() {
      assert.ok(child.stdin.closed && !child.stdin.writable && child.stdout.readableEnded);
      const result = await bounded(lines.next(), mode + ' final EOF');
      assert.equal(result.done, true, mode + ' unexpected message before EOF');
    },
    async initialize() {
      const init = await request('initialize', {
        clientInfo: { name: 'fixture', version: '1' }, capabilities: {}, protocolVersion: '2025-06-18',
      });
      assert.equal(init.capabilities.tools.listChanged, true);
      child.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n');
    },
    async list(available) {
      const { tools } = await request('tools/list');
      assert.equal(tools.some(tool => tool.name === 'otto_security_review_status'), available, mode + ' catalog');
      if (host.generation) {
        const sample = tools.find(tool => tool.name === 'mcp__fixture__sample');
        assert.equal(sample?.description, 'Generation ' + host.generation, mode + ' fresh tool description');
      }
    },
    async restored() {
      const notification = await next('re-list notice', extended ? 40_000 : 10_000);
      assert.equal(notification.method, 'notifications/tools/list_changed');
      observe('catalog_notice');
      await this.list(true);
      observe('catalog_relisted');
    },
    async ping() { await request('ping'); },
  };
}

async function idleScenario() {
  const marker = join(home, 'ottod.running');
  const boot = generation => {
    local.generation = generation;
    writeFileSync(marker, 'pid=' + generation + ' started_unix=1\n');
  };
  await start();
  boot(1);
  const active = [bridge('env'), bridge('config')];
  const unlisted = bridge('env');
  bridges.push(...active, unlisted);
  await Promise.all(bridges.map(b => b.initialize()));
  await Promise.all(active.map(b => b.list(true)));
  assert.equal(local.reads, 4);
  await delay(4500);
  assert.equal(local.reads, 4, 'no catalog polling while healthy');

  // A clean stop and fast restart fit entirely inside both cache windows.
  await stop();
  rmSync(marker);
  await start();
  const started = performance.now();
  boot(2);
  await Promise.all(active.map(b => b.restored()));
  const fastMs = Math.round(performance.now() - started);
  assert.equal(local.reads, 8, 'two reads per listed helper, none for the unlisted one');
  // Also cover overwriting a stale marker before the new daemon is ready.
  local.status = 503;
  boot(3);
  for (let i = 0; i < 60 && local.reads < 12; i++) await delay(100);
  assert.ok(local.reads >= 12, 'neither owner asked during the outage');
  const ready = performance.now();
  local.status = 200;
  await Promise.all(active.map(b => b.restored()));
  const slowMs = Math.round(performance.now() - ready);
  const reads = local.reads;
  await delay(4500);
  assert.equal(local.reads, reads, 'no polling after recovery');
  await Promise.all(bridges.map(b => b.ping())); // also catches a queued duplicate notice
  await Promise.all(bridges.map(async b => { b.child.stdin.end(); await b.closed(null); }));
  assert.equal(unexpected, 0);
  console.log(JSON.stringify({ status: 'passed', fastMs, slowMs, reads, listed: 2, unlisted: 1, unexpected }));
}

async function restartScenario() {
  if (lifecycle) copyFileSync(binary, launcher, constants.COPYFILE_FICLONE);
  await start();
  bridges.push(bridge('env'), bridge('file'));
  const both = fn => Promise.all(bridges.map(fn));
  await both(async b => { await b.initialize(); await b.list(true); });
  note('both_clients_ready');
  if (lifecycle) {
    await both(b => b.alive('initial'));
    // Keep the clients and pipes running across a same-path replacement.
    // Never write to the supplied binary or any installed application.
    const staged = join(home, 'fixture-next');
    copyFileSync(launcher, staged, constants.COPYFILE_FICLONE);
    const original = statSync(launcher).ino;
    renameSync(staged, launcher);
    assert.notEqual(statSync(launcher).ino, original);
    note('temporary_launcher_replaced_same_build');
    await both(b => b.alive('after_replacement'));
  }
  await stop();
  note('catalog_stopped');
  await both(b => b.ping());
  // Let the normal five-second enablement cache expire in the real binaries.
  await delay(5100);
  await both(async b => { await b.list(false); await b.ping(); });
  if (lifecycle) await both(b => b.alive('catalog_offline'));
  note('both_listed_while_offline');
  if (extended) {
    // Simulate the HTTP listener returning before its catalog is ready.
    // Multiple 503s should result in bounded backoff and no tool calls.
    const before = requests;
    local.status = 503;
    await start();
    note('catalog_unavailable');
    await delay(12_000);
    await both(b => b.ping());
    assert.ok(requests - before >= 4 && requests - before <= 24, 'unexpected catalog retry count');
    if (longOutage) {
      const early = requests;
      await delay(60_000);
      await both(b => b.alive('past_initial_retry_window'));
      // Two bridges, each reading two lists. The normal ceiling is at
      // least 2.5s between retries here, then the delay grows after 60s.
      const maxReads = bridges.length * 2 * (1 + 60_000 / 2500);
      assert.ok(requests > early && requests - early <= maxReads, 'unexpected long outage load');
      note('long_outage_backoff_checked');
    }
    await stop();
    local.status = 200;
  } else await delay(1000);
  const restarting = performance.now();
  await start();
  note('catalog_available');
  // No inbound request should be necessary to recover from an empty list.
  await both(b => b.restored());
  note('both_clients_relisted');
  const recoveryMs = Math.round(performance.now() - restarting);
  await both(b => b.ping());
  if (extended) {
    // Preserve the short-update gate. Only the long outage reaches the
    // slower retry interval (up to 30s) beyond the first minute.
    const deadline = longOutage ? 35_000 : 5000;
    assert.ok(recoveryMs < deadline, `clients took over ${deadline}ms to re-list after restart`);
    // Only this test's own bridge exits. The other stdio client must remain
    // usable. The owner has to launch a new process after EOF.
    // Exercise each owner mode in turn. The second interruption must leave
    // the already-relaunched peer healthy, including its original pipes.
    for (const index of lifecycle ? [0, 1] : [0]) {
      const victim = bridges[index];
      const survivor = bridges[1 - index];
      assert.ok(victim.child.kill('SIGTERM'));
      if (lifecycle) await victim.closed('SIGTERM');
      else await bounded(victim.exit, 'first bridge exit');
      note(index ? 'second_bridge_exited' : 'one_bridge_exited');
      await survivor.ping();
      await survivor.list(true);
      if (lifecycle) await survivor.alive('peer_exited');
      const next = bridges[index] = bridge(index ? 'file' : 'env', 2);
      await next.initialize();
      await next.list(true);
      if (lifecycle) await next.alive('fresh_owner_launch');
      note(index ? 'second_owner_relaunched_bridge' : 'owner_relaunched_bridge');
    }
    // A denied catalog is a definitive response. Observe a quiet period
    // longer than the initial retry delay and ensure nothing was replayed.
    local.status = 403;
    await delay(5100);
    await both(b => b.list(false));
    const deniedAt = requests;
    await delay(1200);
    await both(b => b.ping());
    assert.equal(requests, deniedAt, 'authorization denial retried');
    note('denial_respected');
  }
  if (lifecycle) {
    await stop();
    await delay(5100);
    await both(async b => { await b.list(false); await b.alive('before_owner_EOF'); });
    note('offline_at_owner_shutdown');
  }
  await both(async b => {
    b.child.stdin.end();
    await b.closed(null);
  });
  assert.equal(unexpected, 0);
  if (lifecycle) note('both_streams_closed');
  console.log(JSON.stringify({ status: 'passed', clients: bridges.length, requests, recoveryMs, extended, timeline,
    ...(lifecycle ? { outcomes, unexpectedRequests: unexpected } : {}) }));
}

async function independentScenario() {
  await Promise.all([start(local), start(peer)]);
  assert.notEqual(local.port, peer.port);
  bridges.push(bridge('env'), bridge('file', 1, peer));
  await Promise.all(bridges.map(async b => { await b.initialize(); await b.list(true); }));
  const other = bridges[1];
  note('separate_catalogs_ready');

  // One owner closes its helper and its listener. The other helper
  // must stay running and read its own catalog after cache expiry.
  await stop(local);
  bridges[0].child.stdin.end();
  await bridges[0].closed(null);
  note('local_owner_and_catalog_stopped');
  const before = peer.reads;
  await delay(5100);
  await other.list(true);
  assert.ok(peer.reads > before);
  await other.alive('local_owner_offline');
  await start(local);
  const first = bridge('env', 2);
  bridges[0] = first;
  await first.initialize();
  await first.list(true);
  note('local_owner_relaunched');

  const recoveries = [];
  async function outage(label, host, affected, healthy, unavailable) {
    if (unavailable) host.status = 503;
    else await stop(host);
    note(label);
    // A cache hit on the healthy side is insufficient evidence.
    const unaffected = host === peer ? local : peer;
    const previous = unaffected.reads;
    await delay(5100);
    await Promise.all([affected.list(false), healthy.list(true)]);
    assert.ok(unaffected.reads > previous, 'healthy catalog was not read');
    const healthyReads = unaffected.reads;
    await healthy.alive(label);
    await delay(1000);
    const startAt = performance.now();
    if (unavailable) host.status = 200;
    else await start(host);
    await affected.restored();
    const recoveryMs = Math.round(performance.now() - startAt);
    assert.ok(recoveryMs < 5000);
    await healthy.ping();
    assert.equal(unaffected.reads, healthyReads, 'unrelated catalog was retried');
    recoveries.push({ event: label, recoveryMs });
    note(label + '_restored');
  }
  await outage('peer_service_unavailable', peer, other, first, true);
  await outage('peer_listener_stopped', peer, other, first, false);
  await outage('local_listener_stopped', local, first, other, false);
  await Promise.all(bridges.map(async b => { b.child.stdin.end(); await b.closed(null); }));
  assert.equal(unexpected, 0);
  console.log(JSON.stringify({ status: 'passed', clients: bridges.length, independent: true, requests,
    reads: { local: local.reads, peer: peer.reads }, unexpectedRequests: unexpected, recoveries, timeline, outcomes }));
}

// The dummy window asks its client for a catalog, checks the result and stays
// open until its own stdin closes. It never inherits a helper pipe.
async function withWindow(read, exercise) {
  const window = spawn(process.execPath, ['-e', `
    const lines = require('node:readline').createInterface({ input: process.stdin });
    lines.on('line', value => console.log(value === 'refresh' ? 'tools/list' : 'received ' + value));
    console.log('ready');
  `], { cwd: home, env: { HOME: home }, stdio: ['pipe', 'pipe', 'inherit'] });
  const closed = once(window, 'close');
  const lines = createInterface({ input: window.stdout })[Symbol.asyncIterator]();
  async function refresh(expected) {
    window.stdin.write('refresh\n');
    assert.equal((await bounded(lines.next(), 'window request')).value, 'tools/list');
    window.stdin.write(await read() + '\n');
    assert.equal((await bounded(lines.next(), 'window receipt')).value, 'received ' + expected);
    note('window_received_' + expected);
  }
  try {
    assert.equal((await bounded(lines.next(), 'window start')).value, 'ready');
    note('window_opened');
    await exercise(refresh);
  } finally {
    window.stdin.end();
    assert.deepEqual(await bounded(closed, 'window close'), [0, null]);
    assert.equal((await bounded(lines.next(), 'window EOF')).done, true);
    note('window_closed');
  }
}

async function ownerScenario() {
  note('client_owner_started');
  copyFileSync(binary, launcher, constants.COPYFILE_FICLONE);
  await start();
  async function launch() {
    note('launch_requested', { generation: bridges.length + 1 });
    const helper = bridge('env', bridges.length + 1);
    bridges.push(helper);
    await helper.initialize();
    await helper.alive(bridges.length === 1 ? 'initial' : 'fresh_owner_launch');
    return helper;
  }
  let current = await launch();
  async function read() {
    if (current.child.stdout.readableEnded) {
      await current.expectEOF();
      return 'needs_reconnect';
    }
    await current.list(true);
    return 'available';
  }
  await withWindow(read, refresh => refresh('available'));
  const previous = requests;
  await delay(5100); // require a fresh list after the helper's five-second cache
  assert.equal(await read(), 'available');
  assert.ok(requests > previous);
  await current.alive('after_window_close');
  note('same_helper_relisted');

  // A new window alone cannot replace a dead helper or its pipes. Keep the
  // catalog listening throughout, including beyond the normal cache window.
  assert.ok(current.child.kill('SIGTERM'));
  await current.closed('SIGTERM');
  note('helper_exited');
  const stoppedAt = requests;
  await withWindow(read, async refresh => {
    await refresh('needs_reconnect');
    await delay(5100);
    await refresh('needs_reconnect');
    assert.ok(local.server.listening);
    assert.equal(requests, stoppedAt);
    assert.equal(bridges.length, 1);
    note('no_recovery_without_owner_launch');

    current = await launch();
    await refresh('available');
    assert.ok(requests > stoppedAt);
    note('owner_relaunched_bridge');
    await bridges[0].expectEOF();
    note('old_helper_eof_confirmed', { generation: 1 });
  });
  current.child.stdin.end();
  await current.closed(null);
  note('owner_closed_helper');
  assert.equal(unexpected, 0);
  console.log(JSON.stringify({ timeline, outcomes, requests, unexpectedRequests: unexpected }));
}

async function observeOwner() {
  const owner = spawn(process.execPath, [fileURLToPath(import.meta.url), '--fixture-owner'], {
    cwd: home, env: { HOME: home, TMPDIR: home, OTTO_E2E_BIN: binary }, stdio: ['ignore', 'pipe', 'inherit'],
  });
  const closed = once(owner, 'close');
  const lines = createInterface({ input: owner.stdout })[Symbol.asyncIterator]();
  try {
    const [report, exit] = await bounded(Promise.all([lines.next(), closed]), 'owner result', 90_000);
    assert.deepEqual(exit, [0, null], 'client owner failed');
    assert.equal((await lines.next()).done, true);
    assert.equal(owner.stdout.readableEnded, true);
    assert.equal(report.done, false);
    console.log(JSON.stringify({ status: 'passed', owners: true, ...JSON.parse(report.value),
      clientExit: { code: owner.exitCode, signal: owner.signalCode, stdoutEOF: owner.stdout.readableEnded } }));
  } finally {
    if (owner.exitCode === null && !owner.signalCode) {
      owner.kill();
      await closed;
    }
  }
}

try {
  if (idle) {
    assert.ok(!extended && !independent && !process.argv.includes('--owners'), 'run --idle separately');
    await idleScenario();
  } else if (process.argv.includes('--owners')) {
    assert.ok(!extended && !independent, 'run --owners separately');
    await observeOwner();
  } else if (ownerChild) await ownerScenario();
  else if (independent) {
    assert.ok(!extended, 'run --independent separately from single-catalog modes');
    await independentScenario();
  } else await restartScenario();
} finally {
  for (const { child } of bridges) if (child.exitCode === null && !child.signalCode) child.kill();
  await Promise.all([stop(local), stop(peer)]);
  rmSync(home, { recursive: true, force: true });
}
