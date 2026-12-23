import { expect, test } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api } from './live-proof';
import { fixtureHomeFor } from './fixture-agent-env';
import { daemonDataDir } from './insightsSeed';
import { tempDir } from './seed';

// Product, Canvas, Design Hall, Factory, Browser, Simulators and Skills Lab:
// the rows of audit C that live-proof-pages and live-proof-more leave out.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
let root = '';
test.beforeEach(async () => {
  api = await liveApi();
  root = realpathSync(tempDir('otto-e2e-live-'));
  ws = (await api.post('/workspaces', { name: 'Live build', root_path: root })).id;
});
test.afterEach(async () => { await closeWindows(); await api?.dispose(); });
const sql = (statement: string): void => { execFileSync('sqlite3', ['-bail', '-cmd', '.timeout 5000', join(daemonDataDir(), 'otto.db'), statement]); };
const PRODUCT = { 'otto.builtin.product': '1' };
const draft = async (title: string): Promise<string> => (await api.post(`/workspaces/${ws}/product/drafts`, { title })).story.id;

test('Product: a question added elsewhere', async ({ browser }) => {
  const id = await draft('Asked story');
  const a = await openWindow(browser, 'product', ws, PRODUCT);
  const open = async (): Promise<void> => {
    await a.page.locator('.story-row').filter({ hasText: 'Asked story' }).click({ timeout: 30_000 });
    // Under a group of tabs: open each until it shows.
    const tab = a.page.getByRole('tab', { name: /^Questions/ });
    for (const t of await a.page.locator('.product-main .tab-strip .st').all()) {
      if (await tab.isVisible()) break;
      await t.click();
    }
    await tab.click();
    await expect(a.page.locator('.qtab')).toBeVisible({ timeout: 30_000 });
  };
  await open();
  const tab = a.page.locator('.qtab');
  await prove({
    row: 'C/7, questions', what: 'POST /product/stories/{id}/questions', a, reopen: open,
    change: () => api.post(`/product/stories/${id}/questions`, { text: 'Asked from elsewhere?' }),
    shows: async () => (await tab.innerText()).includes('Asked from elsewhere?'),
    reads: () => text(tab),
  });
  await a.close();
});

test('Product: a learning added elsewhere', async ({ browser }) => {
  const add = (title: string) => api.post(`/workspaces/${ws}/product/learnings`, { kind: 'pattern', title, body: 'Because.' });
  await add('First learning');
  const a = await openWindow(browser, 'product/learnings', ws, PRODUCT);
  const view = a.page.locator('.learnings-view');
  await expect(view).toContainText('First learning', { timeout: 30_000 });
  await prove({
    row: 'C/10', what: 'POST /workspaces/{id}/product/learnings', a,
    change: () => add('Second learning'),
    shows: async () => (await view.innerText()).includes('Second learning'),
    reads: () => text(view.locator('.lv-count')),
  });
  await a.close();
});

test('Product: a story added while the socket was down', async ({ browser }) => {
  await draft('Before the cut');
  const a = await openWindow(browser, 'product', ws, PRODUCT);
  const list = a.page.locator('.story-list');
  await expect(list).toContainText('Before the cut', { timeout: 30_000 });
  const shows = async () => (await list.innerText()).includes('After the cut');
  await prove({
    row: 'C/4, resync', what: 'a draft story created while the event socket was cut, then reconnected', a, watchMs: 60_000,
    change: () => a.whileCut(() => draft('After the cut'), shows),
    shows,
    reads: () => text(list),
  });
  await a.close();
});

test('Canvas editor: a board renamed elsewhere', async ({ browser }) => {
  const scene = (await api.post(`/workspaces/${ws}/canvas/scenes`, { title: 'Board before' })).id;
  const a = await openWindow(browser, `canvas/${scene}/editor`, ws);
  const row = a.page.getByTestId('canvas-scene-row').first();
  await expect(row).toContainText('Board before', { timeout: 60_000 });
  await prove({
    row: 'C/13', what: 'PUT /canvas/scenes/{id} {title}', a,
    change: () => api.put(`/canvas/scenes/${scene}`, { title: 'Board after' }),
    shows: async () => (await row.innerText()).includes('Board after'),
    reads: () => text(row),
  });
  await a.close();
});

test('Voice Studio: a provider added elsewhere', async ({ browser }) => {
  const a = await openWindow(browser, 'design/tts', ws);
  const open = async (): Promise<void> => {
    await a.page.getByTestId('tts-manage-providers').click({ timeout: 30_000 });
    await expect(a.page.getByTestId('tts-provider-manager')).toBeVisible();
  };
  await open();
  const list = a.page.getByTestId('tts-provider-manager');
  let id = '';
  try {
    await prove({
      row: 'C/19, voice providers', what: 'POST /product/tts/providers', a, reopen: open,
      // Never called: nothing is spoken in this case.
      change: async () => { id = (await api.post('/product/tts/providers', { name: 'Voice from elsewhere', kind: 'openai_compat', endpoint_url: 'https://voice.example.invalid/v1/audio/speech' })).id; },
      shows: async () => (await list.innerText()).includes('Voice from elsewhere'),
      reads: () => text(list),
    });
  } finally {
    if (id) await api.del(`/product/tts/providers/${id}`).catch(() => undefined);
  }
  await a.close();
});

test('Factory: an item opened by its link', async ({ browser }) => {
  const git = (...args: string[]) => { execFileSync('git', ['-C', root, '-c', 'commit.gpgsign=false', '-c', 'user.name=E2E', '-c', 'user.email=e2e@otto.local', ...args], { stdio: 'ignore' }); };
  git('init', '-q', '-b', 'main');
  git('commit', '-q', '--allow-empty', '-m', 'first');
  const repo = (await api.post(`/workspaces/${ws}/repos`, { path: root, name: 'live-factory' })).id;
  // `start: false`: no agent runs.
  const item = (await api.post(`/workspaces/${ws}/factory/items`, { request: 'Do a thing', title: 'Item before', repo_id: repo, start: false })).id;
  const a = await openWindow(browser, `factory/${item}`, ws);
  const title = a.page.locator('.factory .ph-title');
  await expect(title).toContainText('Item before', { timeout: 30_000 });
  await prove({
    row: 'C/21', what: 'PATCH /factory/items/{id} {title}', a,
    change: () => api.patch(`/factory/items/${item}`, { title: 'Item after' }),
    shows: async () => (await title.innerText()).includes('Item after'),
    reads: () => text(title),
  });
  await a.close();
});

test('Browser: a mark edited elsewhere', async ({ browser }) => {
  // .invalid never resolves; the reader's page is answered here instead.
  const url = 'https://marked.example.invalid/';
  await api.post(`/workspaces/${ws}/browser/tabs`, { url });
  const mark = (await api.post(`/workspaces/${ws}/browser/annotations`, { url, selector: 'p', text: 'A marked passage', comment: 'Note before' })).id;
  const a = await openWindow(browser, 'home', ws);
  await a.page.route('**/api/v1/workspaces/*/browser/page?*', (r) => r.fulfill({ json: { url, title: 'Marked', markdown: 'A marked passage', html: '', engine: 'mock', degraded: false } }));
  await a.page.goto('/#/browser');
  const rail = a.page.locator('.notes-rail');
  await expect(rail).toContainText('Note before', { timeout: 30_000 });
  await prove({
    row: 'C/60', what: 'PATCH /browser/annotations/{id}', a,
    change: () => api.patch(`/browser/annotations/${mark}`, { comment: 'Note after' }),
    shows: async () => (await rail.innerText()).includes('Note after'),
    reads: () => text(rail),
  });
  await a.close();
});

test('Browser: a bookmark and a sign-in added elsewhere', async ({ browser }) => {
  const a = await openWindow(browser, 'browser', ws);
  const start = a.page.locator('.start');
  await expect(start).toBeVisible({ timeout: 30_000 });
  // Bookmarks live in the browser, so the other window is one of the same browser.
  const other = await a.page.context().newPage();
  await other.goto('/#/home');
  await a.page.bringToFront();
  await prove({
    row: 'C/62, bookmarks', what: 'a page bookmarked in another window of the same browser', a,
    change: () => other.evaluate(([key, value]) => localStorage.setItem(key, value), [`otto_browser_bookmarks_${ws}`, JSON.stringify([{ url: 'https://kept.example.invalid/', title: 'Kept page', addedAt: '2026-01-01T00:00:00Z' }])] as const),
    shows: async () => (await start.innerText()).includes('Kept page'),
    reads: () => text(start),
  });
  await other.close();
  const open = async (): Promise<void> => {
    await a.page.getByRole('button', { name: 'More browser actions' }).click();
    await a.page.getByRole('menuitem', { name: /Site credentials/ }).click();
  };
  await open();
  const dialog = a.page.getByRole('dialog', { name: 'Site credentials' });
  await expect(dialog).toContainText('No saved site credentials', { timeout: 30_000 });
  await prove({
    row: 'C/62, sign-ins', what: 'POST /workspaces/{id}/browser/credentials', a, reopen: open,
    change: () => api.post(`/workspaces/${ws}/browser/credentials`, { domain: 'signin.example.invalid', username: 'someone', password: 'not-a-real-one' }),
    shows: async () => (await dialog.innerText()).includes('signin.example.invalid'),
    reads: () => text(dialog),
  });
  await a.close();
});

test('Simulators: a device booted outside Otto', async ({ browser }) => {
  // The daemon's answers are written here: no simulator of this Mac is touched.
  let state = 'shutdown';
  const ready = (platform: string, ok: boolean) => ({ platform, state: ok ? 'ready' : 'unavailable', code: ok ? 'ready' : 'sdk_not_found', summary: ok ? 'Ready' : 'Not set up', tools: [], issues: [], setup_steps: [] });
  const status = { ios: ready('ios', true), android: ready('android', false), checked_at: new Date().toISOString() };
  const capabilities = Object.fromEntries(['boot', 'shutdown', 'delete', 'open_url', 'screenshot', 'stream', 'tap', 'swipe', 'text', 'key_event', 'rotate', 'appearance', 'status_bar', 'clipboard', 'port_forward', 'app_install', 'logs'].map((k) => [k, true]));
  const a = await openWindow(browser, 'browser', ws);
  await a.page.route('**/api/v1/simulators/**', (r) => {
    const path = new URL(r.request().url()).pathname;
    if (path.endsWith('/devices')) return r.fulfill({ json: { devices: [{ id: 'ios:one', platform: 'ios', name: 'Pretend Phone', state, os_version: '26.0', form_factor: 'phone', orientation: 'portrait', is_physical: false, capabilities }], status } });
    if (path.endsWith('/install/status')) return r.fulfill({ json: { running: false, target: null, stage: 'idle', message: '', log_tail: [], updated_at: new Date().toISOString() } });
    if (path.endsWith('/status')) return r.fulfill({ json: status });
    return r.fulfill({ json: [] });
  });
  await a.page.getByRole('button', { name: 'More browser actions' }).click({ timeout: 30_000 });
  await a.page.getByRole('menuitem', { name: /iOS Simulators/ }).click();
  const row = a.page.locator('.simp-item').filter({ hasText: 'Pretend Phone' });
  await expect(row).toContainText('Off', { timeout: 30_000 });
  await prove({
    row: 'C/65', what: 'the device list says the phone is running from now on', a,
    change: async () => { state = 'booted'; },
    shows: async () => (await row.innerText()).includes('Running'),
    reads: () => text(row),
  });
  await a.close();
});

test('Skills Eval: a matrix canceled elsewhere', async ({ browser }) => {
  // Starting one needs a real agent, so the row is written to the throwaway database.
  const id = `matrix-${ws}`;
  sql(`INSERT INTO eval_matrices (id, workspace_id, name, status, created_by, created_at) VALUES ('${id}', '${ws}', 'Bake-off', 'running', 'e2e', '2026-09-24T08:00:00Z');`);
  const a = await openWindow(browser, 'skills-eval/evaluator/matrix', ws);
  const dot = a.page.getByTestId('matrix-view').locator('.mx-item').filter({ hasText: 'Bake-off' }).locator('.mx-dot');
  await expect(dot).toBeVisible({ timeout: 30_000 });
  const before = await dot.getAttribute('aria-label');
  await prove({
    row: 'C/80, matrices', what: 'POST /eval-matrices/{id}/cancel', a,
    change: () => api.post(`/eval-matrices/${id}/cancel`),
    shows: async () => (await dot.getAttribute('aria-label')) !== before,
    reads: async () => String(await dot.getAttribute('aria-label')),
  });
  await a.close();
});

test('Skills Lab: a skill put in an agent\'s folder', async ({ browser }) => {
  const a = await openWindow(browser, 'skills-eval', ws);
  const list = a.page.getByTestId('skill-list');
  await expect(list.or(a.page.getByTestId('skills-browser')).first()).toBeVisible({ timeout: 30_000 });
  const row = a.page.getByTestId('skill-row').filter({ hasText: 'live-from-disk' });
  await prove({
    row: 'C/83', what: 'a skill folder written to the throwaway home', a, watchMs: 40_000,
    change: async () => {
      const dir = join(fixtureHomeFor(daemonDataDir()), '.claude', 'skills', 'live-from-disk');
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, 'SKILL.md'), '---\nname: live-from-disk\ndescription: Written by hand.\n---\nBody.\n');
    },
    shows: async () => (await row.count()) > 0,
    reads: async () => `${await a.page.getByTestId('skill-row').count()} skills`,
  });
  await a.close();
});

test('Skills Lab: the text of the open skill', async ({ browser }) => {
  const name = 'live-open-skill';
  const body = (line: string) => `---\nname: ${name}\ndescription: Kept open.\n---\n${line}\n`;
  await api.post('/library/skills', { name, description: 'Kept open.', body: body('First text.') });
  try {
    const a = await openWindow(browser, 'skills-eval', ws);
    const open = () => a.page.getByTestId('skill-row').filter({ hasText: name }).click({ timeout: 30_000 });
    await open();
    const preview = a.page.getByTestId('skill-preview');
    await expect(preview).toContainText('First text.', { timeout: 30_000 });
    await prove({
      row: 'C/84', what: 'PUT /library/skills/{name}', a, reopen: open,
      change: () => api.put(`/library/skills/${name}`, { body: body('Second text.') }),
      shows: async () => (await preview.innerText()).includes('Second text.'),
      reads: () => text(preview),
    });
    await a.close();
  } finally {
    await api.del(`/library/skills/${name}`).catch(() => undefined);
  }
});

test('Skills Lab: a review deleted elsewhere', async ({ browser }) => {
  const name = 'live-reviewed-skill';
  await api.post('/library/skills', { name, description: 'Reviewed.', body: `---\nname: ${name}\ndescription: Reviewed.\n---\nBody.\n` });
  try {
    // The static check runs no agent.
    const review = (await api.post(`/workspaces/${ws}/skill-reviews`, { skill_name: name, agent_mode: 'static' })).id;
    const a = await openWindow(browser, 'skills-eval/review', ws);
    const rows = a.page.getByTestId('skill-review').locator('.lr-item').filter({ hasText: name });
    await expect(rows).toHaveCount(1, { timeout: 30_000 });
    await expect.poll(async () => (await api.get(`/skill-reviews/${review}`)).status, { timeout: 30_000 }).toBe('done');
    await prove({
      row: 'C/85', what: 'DELETE /skill-reviews/{id}', a,
      change: () => api.del(`/skill-reviews/${review}`),
      shows: async () => (await rows.count()) === 0,
      reads: async () => `${await rows.count()} reviews`,
    });
    await a.close();
  } finally {
    await api.del(`/library/skills/${name}`).catch(() => undefined);
  }
});
