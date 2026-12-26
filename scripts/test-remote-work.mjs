#!/usr/bin/env node
// Remote work between two real daemons on this Mac, as people use it: the
// loopback API of each and, between them, the real network listener with TLS.
//
//   cargo build -p ottod
//   OTTO_E2E_BIN="$PWD/target/debug/ottod" node scripts/test-remote-work.mjs
//
// Each daemon has its own temporary home, data folder, ports and file secrets.
// The installed Otto, its data and the Keychain are not touched. While it runs,
// the worker listens on the network and announces itself with Bonjour, like the
// real one, with random passwords. macOS only.
// --crash ends the daemons with SIGKILL in the restart steps, not SIGTERM.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { chmodSync, closeSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { request } from 'node:https';
import { createServer } from 'node:net';
import { userInfo } from 'node:os';
import { isAbsolute, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const AGENTS = ['claude', 'codex', 'agy', 'grok', 'opencode', 'muse', 'pi'];
const ENDED = ['done', 'failed', 'cancelled', 'lost'];

/** Ports nobody listens on now, all different. */
async function freePorts(n) {
  const servers = await Promise.all(Array.from({ length: n }, () => new Promise((ok, no) => {
    const s = createServer();
    s.once('error', no);
    s.listen(0, '0.0.0.0', () => ok(s));
  })));
  const ports = servers.map((s) => s.address().port);
  await Promise.all(servers.map((s) => new Promise((ok) => s.close(ok))));
  return ports;
}

/** Look until `look` answers with something. */
export async function until(what, look, seconds = 30) {
  const end = Date.now() + seconds * 1000;
  let last;
  for (;;) {
    try {
      const v = await look();
      if (v) return v;
    } catch (e) {
      last = e;
    }
    if (Date.now() > end) throw new Error('waited ' + seconds + ' s for ' + what, { cause: last });
    await delay(100);
  }
}

/** One Mac: a daemon with a home, a data folder and ports of its own. */
export class Mac {
  constructor(root, name, bin, port, tlsPort) {
    Object.assign(this, { name, bin, port, tlsPort, child: null });
    this.home = join(root, name + '-home');
    this.data = join(root, name);
    this.agents = join(root, 'agents');
    for (const d of [this.home, this.data, this.agents]) mkdirSync(d, { recursive: true, mode: 0o700 });
    for (const a of AGENTS) {
      writeFileSync(join(this.agents, a), '#!/bin/sh\nexit 1\n');
      chmodSync(join(this.agents, a), 0o755);
    }
    this.base = 'http://127.0.0.1:' + port;
    this.log = join(root, name + '.log');
  }

  async start() {
    const log = openSync(this.log, 'a');
    // A list of what passes, not what is taken away: nothing of the caller's.
    this.child = spawn(this.bin, [], {
      env: {
        PATH: this.agents + ':/usr/bin:/bin:/usr/sbin:/sbin',
        HOME: this.home, USER: userInfo().username, LOGNAME: userInfo().username,
        SHELL: '/bin/zsh', LANG: 'en_US.UTF-8', TMPDIR: process.env.TMPDIR ?? '/tmp',
        OTTO_DATA_DIR: this.data, OTTO_PORT: String(this.port),
        OTTO_SECRETS: 'file', OTTO_SECRETS_ALLOW_PLAINTEXT: '1',
        OTTO_SELF_IMPROVE: '0', OTTO_CLI_UPDATE: '0',
        OTTO_TAILSCALE_CLI: join(this.data, 'none'), OTTO_CLOUDFLARED_CLI: join(this.data, 'none'),
        OTTO_PLUGINS_HOME: join(this.data, 'plugins-home'), OTTO_SCRATCHES_HOME: this.data + '-scratches',
        OTTO_CONTEXT_ROOT: join(this.data, 'context'), OTTO_IDE_BUILD_CACHE_DIR: join(this.data, 'ide-builds'),
      },
      stdio: ['ignore', log, log],
    });
    closeSync(log);
    const child = this.child;
    this.gone = new Promise((ok) => child.once('exit', ok));
    await until(this.name + ' to answer (see ' + this.log + ')', async () => {
      if (child.exitCode !== null || child.signalCode) throw new Error(this.name + ' ended');
      return (await fetch(this.base + '/api/v1/health')).ok;
    }, 90);
  }

  async stop(signal = 'SIGTERM') {
    if (!this.child) return;
    this.child.kill(signal);
    await this.gone;
    this.child = null;
  }

  async onboard() {
    const r = await this.call('POST', '/onboarding/root', { password: randomBytes(18).toString('base64url'), display_name: this.name });
    this.token = r.token;
  }

  async raw(method, path, body) {
    return fetch(this.base + '/api/v1' + path, {
      method,
      headers: { ...(this.token && { authorization: 'Bearer ' + this.token }), ...(body !== undefined && { 'content-type': 'application/json' }) },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  }

  async call(method, path, body) {
    const r = await this.raw(method, path, body);
    const text = await r.text();
    assert.ok(r.ok, method + ' ' + path + ' on ' + this.name + ': ' + r.status + ' ' + text);
    return text ? JSON.parse(text) : null;
  }

  /** The status of a call that is expected to be refused. */
  async refused(method, path, body) {
    const r = await this.raw(method, path, body);
    assert.ok(!r.ok, method + ' ' + path + ' on ' + this.name + ' was accepted');
    return { status: r.status, message: (await r.json()).message };
  }

  rw(method, path, body) {
    return this.call(method, '/remote-work' + path, body);
  }

  /** Listen on the network, the way the setting does it: after a restart. */
  async listen() {
    await this.call('PUT', '/settings', { network_listener: { enabled: true, port: this.tlsPort } });
    await this.stop();
    await this.start();
    return until(this.name + ' to listen on the network', async () => {
      const h = await this.rw('GET', '/host');
      return h.addresses.length > 0 && h;
    });
  }
}

/** Two fresh daemons; `worker` listens on the network and runs no work yet. */
export async function twoMacs(bin) {
  // Not below /tmp: a session may not open there when HOME is in it.
  const root = realpathSync(mkdtempSync('/var/tmp/otto-two-macs-'));
  const [a, b, tls, unused] = await freePorts(4);
  const sender = new Mac(root, 'sender', bin, a, unused);
  const worker = new Mac(root, 'worker', bin, b, tls);
  const end = async () => {
    await Promise.allSettled([sender.stop(), worker.stop()]);
    // Only what names this run's own folder: a store server, a command.
    for (const line of execFileSync('ps', ['-axo', 'pid=,command='], { encoding: 'utf8', maxBuffer: 1 << 26 }).split('\n')) {
      const pid = Number.parseInt(line, 10);
      if (line.includes(root + '/') && pid > 1 && pid !== process.pid) try { process.kill(pid, 'SIGKILL'); } catch { /* ended */ }
    }
  };
  try {
    await Promise.all([sender, worker].map(async (m) => { await m.start(); await m.onboard(); }));
    await worker.listen();
  } catch (e) {
    await end();
    throw e;
  }
  return { root, sender, worker, end };
}

/** Both people compare the codes and say yes. */
export async function pair(sender, worker, name) {
  const host = await worker.rw('GET', '/host');
  const asked = await sender.rw('POST', '/computers', { address: host.addresses[0], fingerprint: host.fingerprint, name });
  assert.equal(asked.status, 'waiting');
  const [there] = (await worker.rw('GET', '/host')).pending;
  assert.match(asked.code, /^\d{6}$/);
  assert.equal(there.code, asked.code, 'both show the same code');
  await worker.rw('POST', '/host/pairings/' + there.id + '/approve');
  const at = '/computers/pairings/' + asked.id;
  await until('the yes to arrive', async () => (await sender.rw('GET', at)).status === 'allowed');
  assert.deepEqual(await sender.rw('GET', '/computers'), [], 'not in the list before the person here compared the codes');
  await sender.rw('POST', at + '/confirm', { matches: true });
  const done = await until('the pairing', async () => {
    const p = await sender.rw('GET', at);
    return p.status === 'approved' && p;
  });
  return done.computer_id;
}

const git = (dir, ...args) => execFileSync('/usr/bin/git', ['-c', 'user.name=t', '-c', 'user.email=t@localhost', ...args], { cwd: dir, encoding: 'utf8' });

/** A repository with a commit, a change, a new file, and what must stay here. */
export function repository(dir) {
  mkdirSync(join(dir, 'src'), { recursive: true });
  writeFileSync(join(dir, 'src/value.txt'), 'one\n');
  writeFileSync(join(dir, 'big.bin'), randomBytes(2_000_000));
  writeFileSync(join(dir, '.gitignore'), 'ignored.txt\nout/\nruns.txt\n');
  git(dir, 'init', '-q');
  git(dir, 'add', '-A');
  git(dir, 'commit', '-qm', 'first');
  writeFileSync(join(dir, 'src/value.txt'), 'two\n');
  writeFileSync(join(dir, 'new file.txt'), 'untracked\n');
  writeFileSync(join(dir, 'ignored.txt'), 'stays\n');
  writeFileSync(join(dir, '.env'), 'SECRET=stays\n');
  return dir;
}

/** Read a run as the page does, piece by piece, to its end. */
async function follow(mac, id, seen = () => {}) {
  let text = '', offset = 0, known = '';
  for (;;) {
    const p = await mac.rw('GET', '/runs/' + id + '/output?offset=' + offset + '&wait=5&known=' + known);
    assert.equal(p.offset, offset);
    text += p.data;
    offset = p.next;
    known = p.run.state;
    await seen(p, text);
    if (ENDED.includes(known) && offset >= p.total) return { run: p.run, text };
  }
}

const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };

/** Ask a daemon's network listener with a worker token. */
function asWorkerToken(address, token, path) {
  return new Promise((ok, no) => {
    request(address + '/api/v1' + path, { rejectUnauthorized: false, headers: { authorization: 'Bearer ' + token } }, (r) => { r.resume(); ok(r.statusCode); }).once('error', no).end();
  });
}

const ticks = (n) => 'echo started >> runs.txt; echo run $(wc -l < runs.txt); for i in $(seq 1 ' + n + '); do echo tick $i; sleep 0.25; done; echo end';
const allTicks = (n) => ['run 1', ...Array.from({ length: n }, (_, i) => 'tick ' + (i + 1)), 'end'];
const lines = (text) => text.trim().split('\n').map((l) => l.replace(/^run\s+/, 'run '));

async function main() {
  const bin = process.env.OTTO_E2E_BIN;
  assert.ok(process.platform === 'darwin', 'commands are confined with the macOS sandbox');
  assert.ok(bin && isAbsolute(bin) && existsSync(bin), 'Set OTTO_E2E_BIN to the absolute path of a fresh target/debug/ottod');
  const signal = process.argv.includes('--crash') ? 'SIGKILL' : 'SIGTERM';
  const begin = performance.now();
  let last = begin;
  const ok = (what) => {
    const t = performance.now();
    console.log('ok  ' + what + '  (' + ((t - last) / 1000).toFixed(1) + ' s)');
    last = t;
  };

  const { root, sender, worker, end } = await twoMacs(bin);
  let good = false;
  try {
    ok('two daemons run; the worker listens on the network');

    const { addresses, fingerprint, enabled } = await worker.rw('GET', '/host');
    assert.equal(enabled, false, 'off by default');
    const no = await sender.refused('POST', '/remote-work/computers', { address: addresses[0] });
    assert.match(no.message, /does not run work/);
    await worker.rw('PUT', '/host', { enabled: true });
    const near = await until('Bonjour', async () => (await sender.rw('GET', '/nearby')).find((n) => n.fingerprint === fingerprint));
    assert.equal(near.paired, false);
    ok('asking is refused while the work is off; on, the sender finds it by Bonjour at ' + near.address);

    const odd = await sender.rw('POST', '/computers', { address: addresses[0], name: 'Odd' });
    const [ask] = (await worker.rw('GET', '/host')).pending;
    await sender.rw('POST', '/computers/pairings/' + odd.id + '/confirm', { matches: false });
    await worker.raw('POST', '/remote-work/host/pairings/' + ask.id + '/approve');
    await delay(1500);
    assert.deepEqual(await sender.rw('GET', '/computers'), []);
    ok('"They differ" here: a yes there gives nothing');

    let computer = await pair(sender, worker, 'Studio');
    const [listed] = await sender.rw('GET', '/computers');
    assert.equal(listed.state, 'online');
    assert.equal(listed.fingerprint, fingerprint);
    ok('paired: the same code on both sides, approved there, confirmed here');

    const repo = repository(join(root, 'project'));
    const before = git(repo, 'status', '--porcelain', '--ignored');
    const start = (command, results = []) => sender.rw('POST', '/runs', { folder: repo, command, computer, results });
    const seen = await sender.rw('POST', '/preview', { folder: repo });
    assert.deepEqual(seen.files.toSorted(), ['.gitignore', 'big.bin', 'new file.txt', 'src/value.txt']);
    assert.ok(seen.skipped.some((s) => s.path === '.env'));

    let run = await start('cat src/value.txt "new file.txt"; ls -A; mkdir -p out; for i in 1 2 3 4 5 6; do echo tick $i; sleep 0.25; done; cp big.bin out/copy.bin; echo err >&2; exit 0', ['out/*.bin']);
    const pieces = [];
    const first = await follow(sender, run.id, (p) => { if (p.data) pieces.push(p.run.state); });
    assert.deepEqual([first.run.state, first.run.exit_code, first.run.error], ['done', 0, null]);
    assert.ok(pieces.filter((s) => s === 'running').length >= 3, 'output arrives while it runs: ' + pieces);
    assert.match(first.text, /^two\nuntracked\n/);
    assert.match(first.text, /err\n$/);
    assert.doesNotMatch(first.text, /\.env|ignored\.txt/);
    assert.deepEqual(first.run.files.map((f) => f.path), ['out/copy.bin']);
    const file = Buffer.from(await (await sender.raw('GET', '/remote-work/runs/' + run.id + '/results/0')).arrayBuffer());
    assert.ok(file.equals(readFileSync(join(repo, 'big.bin'))), 'the result file is the same, byte for byte');
    assert.equal(git(repo, 'status', '--porcelain', '--ignored'), before, 'the project here is as it was');
    ok('a run with a change and a new file: streamed in ' + pieces.length + ' pieces, exit 0, result file back, .env and ignored files stayed');

    // Apple's git, with a home that has never seen it: no complaint either.
    run = await start('/usr/bin/git status --porcelain; git rev-list --count HEAD; git describe --always --dirty; git show HEAD:src/value.txt', ['out/*.bin']);
    const asked = await follow(sender, run.id);
    assert.equal(asked.run.exit_code, 0);
    assert.match(asked.text, /^1\n[0-9a-f]{7,}\ntwo\n$/);
    assert.deepEqual(asked.run.files, [], 'the file of the run before is no result of this one');
    run = await start('mkdir -p out && cp big.bin out/copy.bin && chmod -R a-w out', ['out/*.bin']);
    assert.equal((await follow(sender, run.id)).run.files.length, 1);
    run = await start('cp big.bin out/copy.bin', ['out/*.bin']);
    const closed = await follow(sender, run.id);
    assert.deepEqual([closed.run.state, closed.run.exit_code, closed.run.files.length], ['done', 0, 1], closed.text);
    ok('git there knows one commit and is clean; a result in a read-only folder does not stop the next run');

    writeFileSync(join(repo, 'src/value.txt'), 'three\n');
    run = await start('cat src/value.txt; ls out; exit 7');
    const second = await follow(sender, run.id);
    assert.deepEqual([second.run.state, second.run.exit_code], ['done', 7]);
    assert.equal(second.text, 'three\ncopy.bin\n');
    assert.ok(second.run.transfer_bytes < 5_000 && first.run.transfer_bytes > 1_900_000, first.run.transfer_bytes + ' then ' + second.run.transfer_bytes);
    ok('after a one-line change ' + second.run.transfer_bytes + ' bytes went over (' + first.run.transfer_bytes + ' the first time); ignored files were kept, exit 7');

    // A child that left the process group and lost its parent, too.
    run = await start('perl -MPOSIX -e \'exit if fork; POSIX::setsid(); $|=1; print "pid $$\\n"; sleep 600\'; sleep 600 & echo pid $!; echo pid $$; wait');
    let pids = [];
    const cancelled = await follow(sender, run.id, async (p, text) => {
      if (pids.length) return;
      const found = [...text.matchAll(/pid (\d+)/g)].map((m) => Number(m[1]));
      if (found.length < 3) return;
      pids = found;
      assert.ok(pids.every(alive));
      await sender.rw('POST', '/runs/' + run.id + '/cancel', {});
    });
    assert.equal(cancelled.run.state, 'cancelled');
    await until('every process to end', () => !pids.some(alive), 5);
    ok('cancel ended the command and all it started');

    const running = (id) => until('output', async () => {
      const r = await sender.rw('GET', '/runs/' + id);
      return r.state === 'running' && r.output_bytes > 20;
    });
    const whole = async (id, n, what) => {
      const { run: r, text } = await follow(sender, id);
      assert.deepEqual([r.state, r.exit_code, r.error, r.reconnecting_since], ['done', 0, null, null], what);
      assert.deepEqual(lines(text), allTicks(n), what);
    };

    run = await start('rm -f runs.txt; ' + ticks(24));
    await running(run.id);
    await sender.stop(signal);
    await sender.start();
    await whole(run.id, 24, 'after a restart of the sender');
    ok('the sender restarted in the middle (' + signal + '): one run, no output lost or twice');

    run = await start('rm -f runs.txt; ' + ticks(40));
    await running(run.id);
    await worker.stop(signal);
    await until('the sender to notice', async () => (await sender.rw('GET', '/runs/' + run.id)).reconnecting_since);
    await worker.start();
    await whole(run.id, 40, 'after a restart of the worker');
    ok('the worker restarted in the middle (' + signal + '): one run, no output lost or twice');

    run = await start('rm -f runs.txt; ' + ticks(8));
    await running(run.id);
    await worker.stop(signal);
    await delay(2500);
    await worker.start();
    await whole(run.id, 8, 'ended while the worker was away');
    ok('a command that ended while its daemon was away kept its exit code and output');

    // What the sender holds for the worker, read before it is deleted.
    const secrets = readFileSync(join(sender.data, 'secrets.json'), 'utf8');
    const key = /otto_wrk_[A-Za-z0-9_-]+/.exec(secrets)[0];
    assert.equal(await asWorkerToken(addresses[0], key, '/remote-work/worker/status'), 200);
    for (const path of ['/settings', '/sessions', '/remote-work/host', '/remote-work/runs']) {
      assert.equal(await asWorkerToken(addresses[0], key, path), 401, path);
    }
    const [client] = (await worker.rw('GET', '/host')).clients;
    await worker.rw('DELETE', '/host/clients/' + client.id);
    assert.equal(await asWorkerToken(addresses[0], key, '/remote-work/worker/status'), 401);
    assert.equal((await sender.rw('GET', '/computers'))[0].state, 'refused');
    run = await start('echo no');
    const refused = await follow(sender, run.id);
    assert.equal(refused.run.state, 'failed');
    assert.match(refused.run.error, /^Studio refuses this Mac: the permission given there was taken back/);
    assert.deepEqual((await worker.rw('GET', '/host/disk')).filter((d) => d.kind === 'repository'), [], 'its folders went with it');
    ok('removed on the worker: the token opens nothing, the next run is refused');

    await sender.rw('DELETE', '/computers/' + computer);
    computer = await pair(sender, worker, 'Studio');
    await sender.rw('DELETE', '/computers/' + computer);
    assert.deepEqual((await worker.rw('GET', '/host')).clients, []);
    assert.doesNotMatch(readFileSync(join(sender.data, 'secrets.json'), 'utf8'), /otto_wrk_/);
    assert.equal((await sender.refused('POST', '/remote-work/runs', { folder: repo, command: 'true' })).status, 409);
    ok('paired again and removed on the sender: gone on both sides, its key too');
    good = true;
  } finally {
    await end();
    if (good) rmSync(root, { recursive: true, force: true });
    else console.error('The two daemons\' logs and data: ' + root);
  }
  ok('all, in ' + ((performance.now() - begin) / 1000).toFixed(0) + ' s; ended and cleaned up');
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
