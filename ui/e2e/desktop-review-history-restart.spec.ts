// R7: review history survives a daemon restart, a review date expires into
// exactly one reassessment, and restoring keeps every earlier record. This
// spec runs its OWN disposable daemon (existing OTTO_E2E_BIN, temp data dir,
// fake agent CLIs, outbound HTTP proxied to a dead port) so it can stop and
// start it; it never touches the shared test daemon or real user data.
import { expect, request, test, type APIRequestContext } from '@playwright/test';
import { spawn, type ChildProcess } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, openSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { killClickhouseFor } from './global-teardown';
import { fixtureAgentEnv } from './fixture-agent-env.ts';
import { report } from './securityReviewFixture';

const BIN = process.env.OTTO_E2E_BIN ?? resolve('..', 'target/debug/ottod');
const PASSWORD = 'disposable-history-test';

function freePort(): Promise<number> {
  return new Promise((done, fail) => {
    const server = createServer();
    server.once('error', fail);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address() as { port: number };
      server.close(() => done(port));
    });
  });
}

class Daemon {
  child?: ChildProcess;
  constructor(readonly dir: string, readonly port: number, readonly log: string) {}
  get api() { return 'http://127.0.0.1:' + this.port + '/api/v1'; }
  async start() {
    const fake = join(this.dir, 'fake-agent-bin');
    mkdirSync(fake, { recursive: true });
    const home = join(this.dir, 'home');
    mkdirSync(home, { recursive: true });
    for (const cli of ['claude', 'codex', 'agy', 'gemini', 'grok', 'opencode', 'muse', 'pi']) {
      writeFileSync(join(fake, cli), '#!/bin/sh\necho "otto e2e: agent CLIs are disabled here"\nexec cat\n');
      chmodSync(join(fake, cli), 0o755);
    }
    const out = openSync(this.log, 'a');
    this.child = spawn(BIN, [], { stdio: ['ignore', out, out], env: {
      ...fixtureAgentEnv(home, fake),
      OTTO_DATA_DIR: this.dir, OTTO_PORT: String(this.port),
      OTTO_SELF_IMPROVE: '0', OTTO_CLI_UPDATE: '0', OTTO_E2E: '1',
      OTTO_TAILSCALE_CLI: join(this.dir, 'no-tailscale'),
      CLAUDE_BIN: '/nonexistent/otto-e2e-no-claude',
      OTTO_PLUGINS_HOME: join(this.dir, 'plugins-home'),
      OTTO_SCRATCHES_HOME: this.dir + '-scratches',
      OTTO_CONTEXT_ROOT: join(this.dir, 'context'),
      OTTO_IDE_BUILD_CACHE_DIR: join(this.dir, 'ide-builds'),
      OTTO_SECRETS: 'file', OTTO_SECRETS_ALLOW_PLAINTEXT: '1',
      HTTP_PROXY: 'http://127.0.0.1:1', HTTPS_PROXY: 'http://127.0.0.1:1', NO_PROXY: '127.0.0.1,localhost,::1',
    } });
    const ctx = await request.newContext();
    try {
      await expect.poll(async () => (await ctx.get(this.api + '/health', { timeout: 2000 }).catch(() => null))?.ok() ?? false,
        { timeout: 90_000, intervals: [500] }).toBe(true);
    } finally { await ctx.dispose(); }
  }
  async stop() {
    const child = this.child;
    if (!child || child.exitCode !== null) return;
    const exited = new Promise((r) => child.once('exit', r));
    child.kill('SIGTERM');
    await Promise.race([exited, new Promise((r) => setTimeout(r, 15_000))]);
    if (child.exitCode === null && child.signalCode === null) { child.kill('SIGKILL'); await exited; }
    killClickhouseFor(this.dir);
  }
}

async function client(api: string, token: string) {
  return request.newContext({ baseURL: api + '/', extraHTTPHeaders: { Authorization: 'Bearer ' + token } });
}

test('history survives restart; a review date expires once; restoring keeps earlier records', async ({}, info) => {
  test.setTimeout(240_000);
  const dir = mkdtempSync(join(tmpdir(), 'otto-r7-'));
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-r7-root-')));
  writeFileSync(join(root, 'sample.txt'), 'example\n'.repeat(4));
  const daemon = new Daemon(dir, await freePort(), info.outputPath('daemon.log'));
  const contexts: APIRequestContext[] = [];
  try {
    await daemon.start();
    const anon = await request.newContext();
    contexts.push(anon);
    const onboard = await anon.post(daemon.api + '/onboarding/root', { data: { password: PASSWORD, display_name: 'History Root' } });
    await expect(onboard).toBeOK();
    const token: string = (await onboard.json()).token;
    let api = await client(daemon.api, token);
    contexts.push(api);
    const created = await api.post('ide/projects', { data: { name: 'History restart', primary_root: root, folders: [root], pinned: true } });
    await expect(created).toBeOK();
    const security = 'ide/projects/' + (await created.json()).project.id + '/security';
    const imported = await api.post(security + '/manage', { data: { action: 'import_sarif', sarif: report(4) } });
    await expect(imported).toBeOK();
    const scanId: string = (await imported.json()).scan_id;
    const saved = security + '/scans/' + scanId;
    const findings: { fingerprint: string; rule: string }[] = (await (await api.get(saved)).json()).findings;
    const fp = (i: number) => findings.find((f) => f.rule === 'sample-0000' + (i + 1))!.fingerprint;
    const manage = async (data: Record<string, unknown>) => {
      const res = await api.post(security + '/manage', { data: { action: 'review_finding', scan_id: scanId, ...data } });
      expect(res.status(), await res.text()).toBeLessThan(300);
    };
    const history = async (i: number) => {
      const res = await api.get(saved + '/review-history?fingerprint=' + encodeURIComponent(fp(i)));
      await expect(res).toBeOK();
      return res.json();
    };
    const status = async () => (await (await api.get(saved + '/review-status')).json());
    const all = async () => Promise.all([0, 1, 2, 3].map(history));

    // 1: deferred for a few seconds; 2: accepted risk; 3: linked PR (local reference); 4: false positive, then restored.
    const due = new Date(Date.now() + 12_000);
    await manage({ fingerprint: fp(0), decision: { state: 'not_relevant', reason: 'Revisit soon' }, previous: null,
      outcome: 'deferred', expected_event: (await history(0)).latest_event, expires_at: due.toISOString() });
    await manage({ fingerprint: fp(1), decision: { state: 'not_relevant', reason: 'Known example risk' }, previous: null,
      outcome: 'accepted_risk', expected_event: (await history(1)).latest_event });
    await manage({ fingerprint: fp(2), decision: { state: 'in_progress', repo_id: 'local-fixture', number: 12 }, previous: null });
    await manage({ fingerprint: fp(3), decision: { state: 'not_relevant', reason: 'Misread', false_positive: true }, previous: null });
    await manage({ fingerprint: fp(3), decision: { state: 'reopen' }, previous: { state: 'not_relevant', reason: 'Misread', false_positive: true } });

    const before = await all();
    expect(await status()).toMatchObject({ total: 4, open: 1, in_progress: 1, not_relevant: 2, false_positives: 0 });
    // Each transition records actor, time, scope, source report, previous state and the decision (reason / link).
    const first = before[0].events[0];
    expect(first).toMatchObject({ scan_id: scanId, previous: null, outcome: 'deferred', expired: false,
      decision: { state: 'not_relevant', reason: 'Revisit soon' } });
    expect(first.actor_id).toBeTruthy();
    expect(Date.parse(first.created_at)).toBeGreaterThan(0);
    expect(['occurrence', 'report', 'project']).toContain(first.scope);
    expect(Date.parse(first.expires_at)).toBe(due.getTime());
    expect(before[2].events[0].decision).toEqual({ state: 'in_progress', repo_id: 'local-fixture', number: 12 });
    expect(before[3].events.map((e: { decision: { state: string } }) => e.decision.state)).toEqual(['reopen', 'not_relevant']);
    expect(before[3].events[0].previous).toMatchObject({ state: 'not_relevant', false_positive: true });

    // Restart before the date: every record and the live state are unchanged.
    await daemon.stop();
    await daemon.start();
    let probe = await api.get(saved + '/review-status');
    if (probe.status() === 401) {
      const login = await anon.post(daemon.api + '/auth/login', { data: { username: 'root', password: PASSWORD } });
      await expect(login).toBeOK();
      api = await client(daemon.api, (await login.json()).token);
      contexts.push(api);
      probe = await api.get(saved + '/review-status');
    }
    await expect(probe).toBeOK();
    expect(await all()).toEqual(before);

    // After the date: exactly one reassessment, however often it is read.
    await new Promise((r) => setTimeout(r, Math.max(0, due.getTime() - Date.now()) + 500));
    for (let i = 0; i < 3; i++) expect(await status()).toMatchObject({ open: 2, in_progress: 1, not_relevant: 1 });
    const expired = await history(0);
    expect(expired.events).toHaveLength(2);
    expect(expired.events[0]).toMatchObject({ expired: true, decision: { state: 'reopen' }, previous: { state: 'not_relevant', reason: 'Revisit soon' } });
    expect(expired.events[1]).toEqual(before[0].events[0]);

    // Restoring the accepted risk keeps its earlier record.
    await manage({ fingerprint: fp(1), decision: { state: 'reopen' }, previous: { state: 'not_relevant', reason: 'Known example risk' } });
    const restored = await history(1);
    expect(restored.events).toHaveLength(2);
    expect(restored.events[1]).toEqual(before[1].events[0]);

    // Restart again: the expiry did not repeat and nothing was lost.
    const settled = await all();
    await daemon.stop();
    await daemon.start();
    expect(await all()).toEqual(settled);
    expect((await history(0)).events.filter((e: { expired: boolean }) => e.expired)).toHaveLength(1);
    const counts = await status();
    expect(counts).toMatchObject({ total: 4, open: 3, in_progress: 1, not_relevant: 0 });
    // Aggregate CI counts carry no reasons.
    for (const text of ['Revisit soon', 'Known example risk', 'Misread', 'local-fixture']) expect(JSON.stringify(counts)).not.toContain(text);
    writeFileSync(info.outputPath('history.json'), JSON.stringify({ before, settled, counts }, null, 2));
  } finally {
    for (const c of contexts) await c.dispose().catch(() => undefined);
    await daemon.stop();
    rmSync(dir, { recursive: true, force: true });
    rmSync(dir + '-scratches', { recursive: true, force: true });
    rmSync(root, { recursive: true, force: true });
  }
});
