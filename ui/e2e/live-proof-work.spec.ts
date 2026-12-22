import { expect, test } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api, type Win } from './live-proof';
import { daemonDataDir, seedInsights } from './insightsSeed';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { chain, node } from './workflowsFixture';
import { canvasNode, workflowRow } from './workflowsUi';

// Threads, Workflows, Insights and branch labels, watched in a second window.
// Agents are the repo's fakes; no real CLI runs.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
let root = '';
const threadsOpen: string[] = [];
test.beforeEach(async () => {
  api = await liveApi();
  // The daemon keeps the resolved path; a session's folder must read the same.
  root = realpathSync(tempDir('otto-e2e-live-'));
  writeFileSync(join(root, 'README.md'), '# Live\n');
  ws = (await api.post('/workspaces', { name: 'Live work', root_path: root })).id;
});
test.afterEach(async () => {
  await closeWindows();
  for (const id of threadsOpen.splice(0)) await api.post(`/runtime-sessions/${id}/close`).catch(() => undefined);
  await api?.dispose();
});

async function thread(title: string): Promise<string> {
  const { id } = await api.post(`/workspaces/${ws}/runtime-sessions`, { provider: 'codex', cwd: root, title });
  threadsOpen.push(id);
  await api.post(`/runtime-sessions/${id}/prompt`, { text: 'hello' });
  await expect.poll(async () => (await api.get(`/runtime-sessions/${id}`)).last_turn_status, { timeout: 40_000 }).toBe('completed');
  return id;
}

const statusBar = (w: Win) => w.page.locator('.statusbar').getByRole('button', { name: /All activity/ });
const threadsNav = (w: Win) => w.page.locator('.navigator [data-nav-id="threads"]');
const SURFACES = [
  { name: 'status bar', shows: async (w: Win) => /[1-9]\d* working/.test(await statusBar(w).innerText()), reads: (w: Win) => text(statusBar(w)) },
  { name: 'sidebar Threads badge', shows: async (w: Win) => /[1-9]\d* working/.test((await threadsNav(w).getAttribute('title')) ?? ''), reads: async (w: Win) => `${await threadsNav(w).getAttribute('title')} | ${await text(threadsNav(w))}` },
  { name: 'Home Working', shows: async (w: Win) => (await w.page.locator('[data-card="running"]').innerText()).includes('Runs long'), reads: (w: Win) => text(w.page.locator('[data-card="running"]')) },
];
for (const s of SURFACES) {
  test(`2: a structured thread that is running counts as working: ${s.name}`, async ({ browser }) => {
    const id = await thread('Runs long');
    const a = await openWindow(browser, 'home', ws, { otto_rail_expanded: '1' });
    await expect(a.page.locator('[data-card="running"]')).toBeVisible({ timeout: 30_000 });
    await expect(threadsNav(a)).toBeVisible();
    await prove({
      row: `A/N working: ${s.name}`, what: 'a prompt sent over REST keeps a codex (fake) thread working', a,
      change: async () => {
        await api.post(`/runtime-sessions/${id}/prompt`, { text: 'hang' });
        await expect.poll(async () => (await api.get(`/runtime-sessions/${id}`)).status, { timeout: 20_000 }).toBe('working');
      },
      shows: () => s.shows(a),
      reads: () => s.reads(a),
      // The count is missing after a reload too, so the proof is another window
      // that does show the thread working at this moment.
      proof: async () => {
        const b = await openWindow(browser, `threads/${id}`, ws);
        await expect(b.page.getByTestId(`thread-status-${id}`)).toContainText('Working', { timeout: 30_000 });
        await b.close();
        expect((await api.get(`/runtime-sessions/${id}`)).status).toBe('working');
        await a.page.reload();
        await expect(a.page.locator('[data-card="running"]')).toBeVisible({ timeout: 30_000 });
        await a.page.waitForTimeout(3_000); // ui-guards: allow — the reloaded page reads its sessions
      },
      gap: 'A/N working: structured threads are not in ws.sessions, so nothing outside Threads counts them',
    });
    await a.close();
  });
}

/** A Delay step waits 10 s at most, so a long run is several of them. */
const DELAY = (...ms: number[]) => chain(...ms.map((t, i) => node(`wait${i}`, 'delay', `Wait ${i}`, { ms: t })));
async function run(workflowId: string, settle: boolean): Promise<string> {
  const { id } = await api.post(`/workflows/${workflowId}/run`);
  if (settle) await settled(id);
  return id;
}
async function settled(id: string): Promise<void> {
  await expect.poll(async () => (await api.get(`/workflow-runs/${id}`)).status, { timeout: 40_000 }).not.toMatch(/running|pending/);
}

test('3: Workflows All tab: the active count when a run starts', async ({ browser }) => {
  const { id } = await api.post(`/workspaces/${ws}/workflows`, { name: 'Counted', description: '', graph: DELAY(50) });
  await run(id, true);
  await api.patch(`/workflows/${id}`, { name: 'Counted', description: '', graph: DELAY(...Array.from({ length: 9 }, () => 10_000)) });
  const a = await openWindow(browser, 'workflows/all', ws);
  const row = workflowRow(a.page, id);
  await expect(row.locator('.latest')).toContainText(/ago|now|s/, { timeout: 30_000 });
  let runId = '';
  await prove({
    row: 'A/Workflows: All tab, run starts', what: 'run started over REST', a,
    change: async () => { runId = await run(id, false); await expect.poll(async () => (await api.get(`/workflow-runs/${runId}`)).status, { timeout: 20_000 }).toBe('running'); },
    shows: async () => /active|Running|In progress/.test(await row.innerText()),
    reads: () => text(row),
    gap: 'A/Workflows: the All tab does not read workflow_run_updated, so the active count is the one from when it opened',
  }).finally(() => api.post(`/workflow-runs/${runId}/cancel`).catch(() => undefined));
  await a.close();
});

test('3: Workflows All tab: the last run when a run ends', async ({ browser }) => {
  const { id } = await api.post(`/workspaces/${ws}/workflows`, { name: 'Never run yet', description: '', graph: DELAY(50) });
  const a = await openWindow(browser, 'workflows/all', ws);
  const row = workflowRow(a.page, id);
  await expect(row).toContainText('Never run', { timeout: 30_000 });
  await prove({
    row: 'A/Workflows: All tab, run ends', what: 'first run started over REST and finished', a,
    change: () => run(id, true),
    shows: async () => (await row.getByTestId('wf-last-run-none').count()) === 0,
    reads: () => text(row),
    gap: 'A/Workflows: the All tab does not read workflow_run_updated, so "last run" is the one from when it opened',
  });
  await a.close();
});

test('4: Insights: a report made while the page is open', async ({ browser }) => {
  seedInsights();
  const a = await openWindow(browser, 'insights', ws);
  const list = a.page.getByTestId('report-list');
  const rows = list.locator('.rep-row');
  await expect(rows.first()).toBeVisible({ timeout: 30_000 });
  const count = await rows.count();
  await prove({
    row: 'A/Insights: reports list', what: 'report files written by a run, then the scheduler\'s insight_ready event', a,
    change: async () => {
      const dir = join(daemonDataDir(), 'insights', 'daily');
      mkdirSync(dir, { recursive: true });
      const stem = 'daily-20260924_20260924';
      writeFileSync(join(dir, `summary-${stem}.md`), '# Insights summary — Thu, 24 Sep 2026 (daily)\n\nMade while the page was open.\n');
      writeFileSync(join(dir, `metrics-${stem}.json`), JSON.stringify({ combined: { stats: { total_sessions: 5 } } }));
      writeFileSync(join(dir, `report-${stem}.html`), '<!doctype html><title>Daily</title><h1>Made while open</h1>');
      await a.deliver({ type: 'insight_ready', period: 'daily 2026-09-24', session_id: null });
    },
    shows: async () => /24 Sep|Sep 24/.test(await list.innerText()) || (await rows.count()) > count,
    reads: async () => `${await rows.count()} rows; first: ${await text(rows)}`,
    gap: 'A/Insights: nothing on the page reads insight_ready',
  });
  await a.close();
});

test('5: a thread closed in A, then reopened and renamed in B', async ({ browser }) => {
  const keep = await thread('Stays open');
  const id = await thread('Old title');
  const a = await openWindow(browser, `threads/${keep}`, ws);
  const side = a.page.getByTestId('threads-sidebar');
  const row = side.getByTestId(`thread-row-${id}`);
  await expect(row).toBeVisible({ timeout: 30_000 });
  await row.locator('.tr-main').click({ button: 'right' });
  await a.page.locator('.ctx-menu').getByRole('menuitem', { name: /^Close thread/ }).click();
  await a.page.getByRole('dialog').getByRole('button', { name: 'Close thread' }).click();
  await expect.poll(async () => (await api.get(`/runtime-sessions/${id}`)).status, { timeout: 20_000 }).toBe('closed');
  const open = side.getByTestId('threads-active-list').getByTestId(`thread-row-${id}`);
  await expect(open).toHaveCount(0, { timeout: 15_000 });
  const history = side.getByTestId(`thread-history-${id}`);
  if (!(await history.isVisible())) await side.getByTestId('threads-history-toggle').click();
  await expect(history).toBeVisible({ timeout: 15_000 });
  const b = await openWindow(browser, `threads/${id}`, ws);
  const revive = b.page.getByRole('button', { name: 'Revive', exact: true });
  await expect(revive).toBeVisible({ timeout: 30_000 });
  await prove({
    row: 'A/Threads: closed thread reopened', what: 'closed in A; reopened in window B, prompted and renamed over REST', a,
    change: async () => {
      await revive.click();
      await expect.poll(async () => (await api.get(`/runtime-sessions/${id}`)).status, { timeout: 30_000 }).not.toBe('closed');
      await api.patch(`/runtime-sessions/${id}`, { title: 'New title' });
      await api.post(`/runtime-sessions/${id}/prompt`, { text: 'hello again' });
    },
    shows: async () => (await open.count()) === 1 && (await open.innerText()).includes('New title'),
    reads: async () => `open list: ${await text(open)} | history: ${await text(history)}`,
    gap: 'A/Threads: a closed row takes no status or title from provider_session.updated',
  });
  await b.close();
  await a.close();
});

function gitRepo(): (...args: string[]) => void {
  const git = (...args: string[]) => { execFileSync('git', ['-C', root, ...args], { stdio: 'ignore' }); };
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  git('add', '.');
  git('commit', '-q', '-m', 'init');
  return git;
}
test('6: branch label on an Agents row after git checkout on disk', async ({ browser }) => {
  const git = gitRepo();
  await api.post(`/workspaces/${ws}/repos`, { path: root, name: 'live-branch' });
  const s = await api.post(`/workspaces/${ws}/sessions`, { kind: 'agent', provider: 'shell', title: 'In the repo', cwd: root, meta: { origin: 'e2e' } });
  const a = await openWindow(browser, 'git', ws, { otto_nav_all_ws: '0', otto_right_open: '0' });
  const row = a.page.getByTestId(`agents-row-${s.id}`);
  // Agents never asks for a branch itself: the row names the folder until some
  // Git surface of this window has read the repository. So visit Git first.
  const viaGit = async (): Promise<void> => {
    await a.page.evaluate(() => { location.hash = '#/git'; });
    const tab = a.page.locator('.git-tab', { hasText: 'live-branch' });
    // After a reload the tab comes back by itself, a moment later.
    if (!(await tab.waitFor({ timeout: 5_000 }).then(() => true, () => false))) {
      await a.page.locator('.git-tab-new').click({ timeout: 30_000 });
      await a.page.locator('.ctx-menu .ctx-search-input').fill('live-branch');
      await a.page.locator('.ctx-menu').getByRole('menuitem', { name: 'live-branch' }).first().click();
    }
    await expect(a.page.locator('.git-tab', { hasText: 'live-branch' })).toBeVisible({ timeout: 30_000 });
    await expect(a.page.locator('.git-tab', { hasText: 'live-branch' })).toContainText(/main|probe/, { timeout: 30_000 });
    await a.page.evaluate(() => { location.hash = '#/agents'; });
    await expect(row).toBeVisible({ timeout: 30_000 });
  };
  await viaGit();
  await expect(row).toContainText('main', { timeout: 30_000 });
  await prove({
    row: 'A/Branch label: Agents row', what: 'git checkout -b probe in a terminal', a,
    change: async () => git('checkout', '-q', '-b', 'probe'),
    shows: async () => (await row.innerText()).includes('probe'),
    reads: () => text(row),
    reopen: viaGit,
    gap: 'A/Branch label: repo_status_changed only marks the repo dirty while no Git surface is open',
  });
  await a.close();
});
for (const card of [true, false]) {
  test(`6: branch label on a Threads row after git checkout on disk, details card ${card ? 'open' : 'closed'}`, async ({ browser }) => {
    const git = gitRepo();
    await api.post(`/workspaces/${ws}/repos`, { path: root, name: 'live-branch' });
    const id = await thread('In the repo');
    const a = await openWindow(browser, `threads/${id}`, ws, { otto_right_open: '0', otto_threads_chrome_v1: JSON.stringify({ cardVisible: card }) });
    const label = a.page.getByTestId('threads-sidebar').getByTestId(`thread-row-${id}`).locator('.tr-branch');
    await expect(label).toHaveText('main', { timeout: 30_000 });
    await prove({
      row: `A/Branch label: Threads row, details card ${card ? 'open' : 'closed'}`, what: 'git checkout -b probe in a terminal', a,
      change: async () => git('checkout', '-q', '-b', 'probe'),
      shows: async () => (await label.innerText()) === 'probe',
      reads: () => text(label),
      // The card follows the repository, and the row reads the same status.
      gap: card ? undefined : 'A/Branch label: repo_status_changed only marks the repo dirty while no Git surface is open',
    });
    await a.close();
  });
}

test('7: a workflow open and unedited in A, saved by someone else', async ({ browser }) => {
  const one = chain(node('first', 'log', 'First'));
  const two = chain(node('first', 'log', 'First'), node('added', 'log', 'Added elsewhere'));
  const { id } = await api.post(`/workspaces/${ws}/workflows`, { name: 'Edited twice', description: '', graph: one });
  const a = await openWindow(browser, `workflows/${id}`, ws);
  await expect(canvasNode(a.page, 'first')).toBeVisible({ timeout: 30_000 });
  await prove({
    row: 'A/Workflows: editor', what: 'a step added and saved over REST', a,
    change: () => api.patch(`/workflows/${id}`, { name: 'Edited twice', description: '', graph: two }),
    shows: async () => (await canvasNode(a.page, 'added').count()) > 0 || (await a.page.getByText(/changed (elsewhere|in another|by)|newer version/i).count()) > 0,
    reads: async () => `${await a.page.getByTestId('wf-node').count()} steps on the canvas`,
    gap: 'A/Workflows: the editor loads once per workflow id and follows no event',
  });
  await a.close();
});

for (const cut of [false, true]) {
  test(`12: a thread that started waiting while the socket was ${cut ? 'down' : 'up'}: the Threads badge`, async ({ browser }) => {
    const id = await thread('Asks something');
    const a = await openWindow(browser, 'home', ws, { otto_rail_expanded: '1' });
    await expect(threadsNav(a)).toBeVisible({ timeout: 30_000 });
    const ask = async (): Promise<void> => {
      await api.post(`/runtime-sessions/${id}/prompt`, { text: 'ask' });
      await expect.poll(async () => JSON.stringify(await api.get(`/runtime-sessions/${id}`)), { timeout: 20_000 }).toContain('waiting');
    };
    const title = async (): Promise<string> => (await threadsNav(a).getAttribute('title')) ?? '';
    await prove({
      row: `A/Sidebar: Threads badge, socket ${cut ? 'dropped' : 'up'}`, what: `a thread asked for approval${cut ? ' while the event socket was cut, then reconnected' : ''}`, a, watchMs: cut ? 60_000 : undefined,
      change: () => (cut ? a.whileCut(ask) : ask()),
      shows: async () => /waiting on you/.test(await title()),
      reads: title,
      // Home never reads the threads' own list: opening Threads does.
      proof: async () => {
        await a.page.evaluate(() => { location.hash = '#/threads'; });
        await expect.poll(title, { timeout: 30_000 }).toMatch(/waiting on you/);
      },
      gap: cut ? 'A/Sidebar: the waiting set has no resync of its own' : undefined,
    });
    await a.close();
  });
}
