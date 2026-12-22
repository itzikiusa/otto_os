// B/G10 after a daemon restart: the files change while no daemon runs, so no
// watcher sees it and no event is ever sent. The open page must catch up when
// the daemon is back, and be watched again after it. Runs its OWN disposable
// daemon (OTTO_E2E_BIN, temp data dir, fake agent CLIs) to stop and start it;
// the shared test daemon is left alone.
import { expect, request, test } from '@playwright/test';
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { chmodSync, mkdirSync, openSync, realpathSync, writeFileSync } from 'node:fs';
import { createServer, type AddressInfo } from 'node:net';
import { join, resolve } from 'node:path';
import { fixtureAgentEnv } from './fixture-agent-env.ts';
import { killClickhouseFor } from './global-teardown';
import { closeWindows, openWindow, prove, text } from './live-proof';
import { tempDir } from './seed';

test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

const BIN = process.env.OTTO_E2E_BIN ?? resolve('..', 'target/debug/ottod');
const freePort = (): Promise<number> => new Promise((done, fail) => {
  const s = createServer().once('error', fail).listen(0, '127.0.0.1', () => {
    const { port } = s.address() as AddressInfo;
    s.close(() => done(port));
  });
});

test('12: files changed while the daemon was stopped, and after it came back', async ({ browser }, info) => {
  const data = realpathSync(tempDir('otto-e2e-live-restart-'));
  const fake = join(data, 'fake-agent-bin');
  mkdirSync(fake);
  mkdirSync(join(data, 'home'));
  for (const cli of ['claude', 'codex', 'agy', 'grok', 'opencode', 'muse', 'pi']) {
    writeFileSync(join(fake, cli), '#!/bin/sh\nexec cat\n');
    chmodSync(join(fake, cli), 0o755);
  }
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const http = await request.newContext();
  let child: ChildProcess | undefined;
  const start = async (): Promise<void> => {
    const out = openSync(info.outputPath('daemon.log'), 'a');
    child = spawn(BIN, [], { stdio: ['ignore', out, out], env: {
      ...fixtureAgentEnv(join(data, 'home'), fake),
      OTTO_DATA_DIR: data, OTTO_PORT: String(port), OTTO_E2E: '1',
      OTTO_SELF_IMPROVE: '0', OTTO_CLI_UPDATE: '0', OTTO_TAILSCALE_CLI: join(data, 'no-tailscale'),
      CLAUDE_BIN: '/nonexistent/otto-e2e-no-claude',
      OTTO_PLUGINS_HOME: join(data, 'plugins-home'), OTTO_SCRATCHES_HOME: `${data}-scratches`,
      OTTO_CONTEXT_ROOT: join(data, 'context'), OTTO_IDE_BUILD_CACHE_DIR: join(data, 'ide-builds'),
    } });
    await expect.poll(async () => (await http.get(`${base}/api/v1/health`, { timeout: 2_000 }).catch(() => null))?.ok() ?? false,
      { timeout: 90_000, intervals: [500] }).toBe(true);
  };
  const stop = async (): Promise<void> => {
    const c = child;
    child = undefined;
    if (!c || c.exitCode !== null) return;
    const gone = new Promise((r) => c.once('exit', r));
    c.kill('SIGTERM');
    const late = setTimeout(() => c.kill('SIGKILL'), 15_000);
    await gone;
    clearTimeout(late);
    killClickhouseFor(data);
  };
  try {
    await start();
    const root = await http.post(`${base}/api/v1/onboarding/root`, { data: { password: 'disposable-restart-test', display_name: 'Restart Root' } });
    await expect(root).toBeOK();
    const token: string = (await root.json()).token;
    const post = async (path: string, body: unknown): Promise<{ id: string }> => {
      const r = await http.post(`${base}/api/v1${path}`, { data: body, headers: { Authorization: `Bearer ${token}` } });
      expect(r.ok(), await r.text()).toBe(true);
      return r.json();
    };
    const dir = realpathSync(tempDir('otto-e2e-live-git-'));
    const git = (...args: string[]): void => { execFileSync('git', ['-C', dir, '-c', 'user.email=e2e@otto.local', '-c', 'user.name=E2E', '-c', 'commit.gpgsign=false', ...args], { stdio: 'ignore' }); };
    git('init', '-q', '-b', 'main');
    writeFileSync(join(dir, 'a.txt'), 'one\n');
    git('add', '.');
    git('commit', '-q', '-m', 'init');
    const ws = (await post('/workspaces', { name: 'Live restart', root_path: dir })).id;
    const repo = (await post(`/workspaces/${ws}/repos`, { path: dir, name: 'live-restart' })).id;

    const a = await openWindow(browser, `git/${repo}/graph`, ws, {
      otto_base: base, otto_token: token,
      otto_git_auto_fetch: JSON.stringify({ enabled: false }), otto_right_open: '0', otto_nav_all_ws: '0',
    });
    await expect(a.page.locator('.graph-row').first()).toBeVisible({ timeout: 30_000 });
    const wip = a.page.locator('.wip-row');
    await expect(wip).toHaveCount(0);
    await prove({
      row: 'B/G10, daemon restart', what: 'a tracked file edited while no daemon ran', a, watchMs: 60_000,
      change: async () => {
        await stop();
        writeFileSync(join(dir, 'a.txt'), 'edited while the daemon was down\n');
        await start();
      },
      shows: async () => (await wip.count()) > 0,
      reads: () => text(wip),
    });
    const stashes = a.page.locator('section.side-section[aria-label="Stashes"] .ssh-count');
    await prove({
      row: 'B/G10, watched again after the restart', what: 'git stash in a terminal', a,
      change: async () => git('stash', '-q'),
      shows: async () => (await wip.count()) === 0 && (await stashes.innerText({ timeout: 1_000 })) === '1',
      reads: () => text(stashes),
    });
  } finally {
    await closeWindows();
    await stop();
    await http.dispose();
  }
});
