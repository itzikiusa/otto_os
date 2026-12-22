import { expect, test, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api } from './live-proof';
import { daemonDataDir, seedInsights } from './insightsSeed';
import { tempDir } from './seed';
import { chain, node } from './workflowsFixture';
import { canvasNode, selectStep, workflowRow } from './workflowsUi';

// Workflows, Insights, Rooms, older goal loops and Home's on-demand panels:
// what the other live-proof specs don't cover — a cut socket, edits in
// progress, and changes the daemon makes by itself.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
let root = '';
test.beforeEach(async () => {
  api = await liveApi();
  root = realpathSync(tempDir('otto-e2e-live-'));
  ws = (await api.post('/workspaces', { name: 'Live flows', root_path: root })).id;
});
test.afterEach(async () => { await closeWindows(); await api?.dispose(); });
const shell = async (title: string): Promise<string> =>
  (await api.post(`/workspaces/${ws}/sessions`, { kind: 'agent', provider: 'shell', title, cwd: root, meta: { origin: 'e2e' } })).id;
const one = chain(node('first', 'log', 'First'));
const two = chain(node('first', 'log', 'First'), node('added', 'log', 'Added elsewhere'));

test('Workflows All tab: a run that ended while the socket was down', async ({ browser }) => {
  const { id } = await api.post(`/workspaces/${ws}/workflows`, { name: 'Never run yet', description: '', graph: one });
  const a = await openWindow(browser, 'workflows/all', ws);
  const row = workflowRow(a.page, id);
  await expect(row).toContainText('Never run', { timeout: 30_000 });
  await prove({
    row: 'A/Workflows: All tab, socket cut', what: 'first run started and finished while the socket was cut', a, watchMs: 60_000,
    change: () => a.whileCut(async () => {
      const run = await api.post(`/workflows/${id}/run`);
      await expect.poll(async () => (await api.get(`/workflow-runs/${run.id}`)).status, { timeout: 40_000 }).not.toMatch(/running|pending/);
    }),
    shows: async () => (await row.count()) === 1 && (await row.getByTestId('wf-last-run-none').count()) === 0,
    reads: () => text(row),
  });
  await a.close();
});

test('Workflow editor: unsaved edits, the selected step and the caret survive a save made elsewhere', async ({ browser }) => {
  const { id } = await api.post(`/workspaces/${ws}/workflows`, { name: 'Edited twice', description: '', graph: one });
  const a = await openWindow(browser, `workflows/${id}`, ws);
  await expect(canvasNode(a.page, 'first')).toBeVisible({ timeout: 30_000 });
  await selectStep(a.page, 'first');
  const name = a.page.getByTestId('wf-inspector').getByLabel('Name', { exact: true });
  await name.fill('My edit');
  const notice = a.page.getByTestId('wf-newer');
  await prove({
    row: 'A/Workflows: editor with unsaved edits', what: 'a step added and saved over REST', a,
    change: () => api.patch(`/workflows/${id}`, { name: 'Edited twice', description: '', graph: two }),
    shows: async () => (await notice.count()) === 1,
    reads: () => text(notice),
  });
  await expect(name).toHaveValue('My edit');
  await expect(name).toBeFocused();
  await expect(canvasNode(a.page, 'added')).toHaveCount(0);
  await notice.getByRole('button', { name: 'Compare' }).click();
  await expect(a.page.getByRole('dialog')).toBeVisible();
  await a.close();
});

test('Insights: the schedule in Settings, changed elsewhere, socket up and cut', async ({ browser }) => {
  const was = await api.get('/insights/config');
  const a = await openWindow(browser, 'settings/insights', ws);
  const daily = a.page.getByRole('switch').first();
  await expect(daily).toHaveAttribute('aria-checked', String(was.daily), { timeout: 30_000 });
  const set = (on: boolean) => api.put('/insights/config', { ...was, daily: on });
  await prove({
    row: 'A/Insights: schedule', what: 'daily reports switched over REST', a,
    change: () => set(!was.daily),
    shows: async () => (await daily.getAttribute('aria-checked')) === String(!was.daily),
  });
  await prove({
    row: 'A/Insights: schedule, socket cut', what: 'daily reports switched back while the socket was cut', a, watchMs: 60_000,
    change: () => a.whileCut(() => set(was.daily)),
    shows: async () => (await daily.getAttribute('aria-checked')) === String(was.daily),
  });
  await a.close();
});

test('Rooms: a room that ends by itself, and one started while the socket was down', async ({ browser }) => {
  const id = await shell('Shared session');
  await api.post(`/sessions/${id}/room`, { name: 'E2E' });
  const a = await openWindow(browser, 'rooms', ws);
  const list = a.page.locator('.rooms-page');
  await expect(list).toContainText('Shared session', { timeout: 30_000 });
  await prove({
    row: 'A/Rooms: a room ended by the daemon', what: 'the shared session was stopped', a,
    change: () => api.post(`/sessions/${id}/kill`),
    shows: async () => !(await list.innerText()).includes('Shared session'),
    reads: () => text(list),
  });
  const next = await shell('Started while away');
  let room = '';
  await prove({
    row: 'A/Rooms: lobby, socket cut', what: 'a room started while the socket was cut', a, watchMs: 60_000,
    change: () => a.whileCut(async () => { room = (await api.post(`/sessions/${next}/room`, { name: 'E2E' })).room_id; }),
    shows: async () => (await list.innerText()).includes('Started while away'),
    reads: () => text(list),
  });
  await api.del(`/rooms/${room}`);
  await a.close();
});

test('Rooms: a recap prepared elsewhere', async ({ browser }) => {
  const id = await shell('Recorded session');
  const room = (await api.post(`/sessions/${id}/room`, { name: 'E2E' })).room_id;
  const a = await openWindow(browser, 'rooms/recaps', ws);
  const page = a.page.locator('.recaps-page');
  await expect(page).toContainText('Room recaps', { timeout: 30_000 });
  await prove({
    row: 'A/Rooms: recap archives', what: 'a recap prepared over REST', a,
    change: () => api.post(`/rooms/${room}/recaps`, { allow_unavailable_speech: true }),
    shows: async () => ((await page.textContent()) ?? '').includes('Recorded session'),
    reads: () => text(page),
  });
  await api.del(`/rooms/${room}`);
  await a.close();
});

test('Rooms: connection settings and recap engines saved elsewhere, with and without typed text', async ({ browser }) => {
  const ice = await api.get('/room-settings');
  const engine = await api.get('/room-recap-settings');
  const put = (over: Record<string, unknown>): Promise<unknown> =>
    api.put('/room-settings', { public_origin: ice.public_origin, stun_urls: ice.stun_urls, turn_urls: ice.turn_urls, relay_only: ice.relay_only, ...over });
  const a = await openWindow(browser, 'rooms', ws);
  const open = async (): Promise<void> => { await a.page.getByRole('button', { name: 'Connection settings' }).first().click({ timeout: 30_000 }); };
  await open();
  const origin = a.page.getByLabel('Public HTTPS origin');
  const stun = a.page.getByLabel('STUN servers, one per line');
  await expect(origin).toHaveValue(ice.public_origin, { timeout: 30_000 });
  await prove({
    row: 'final, room settings', what: 'PUT /room-settings', a,
    change: () => put({ stun_urls: ['stun:one.example.test:3478'] }),
    shows: async () => (await stun.inputValue()).includes('one.example.test'),
    reads: () => stun.inputValue(),
    reopen: open,
  });
  await origin.fill('https://mine.example.test');
  const notice = a.page.getByTestId('saved-elsewhere');
  await prove({
    row: 'final, room settings, typed text', what: 'the STUN servers changed over REST', a,
    change: () => put({ stun_urls: ['stun:two.example.test:3478'] }),
    shows: async () => (await notice.count()) > 0,
    reads: async () => `origin: "${await origin.inputValue()}"; notice: ${await text(notice)}`,
    reopen: open,
  });
  await expect(origin).toHaveValue('https://mine.example.test');
  await expect(origin).toBeFocused();
  await notice.getByRole('button', { name: 'Show saved version' }).click();
  await expect(stun).toHaveValue('stun:two.example.test:3478');
  await put({});
  await a.close();

  const b = await openWindow(browser, 'rooms/recaps', ws);
  const engines = async (): Promise<void> => { await b.page.getByRole('button', { name: 'Local engines…' }).click({ timeout: 30_000 }); };
  await engines();
  const language = b.page.getByLabel('Speech language');
  await expect(language).toHaveValue(engine.language, { timeout: 30_000 });
  await prove({
    row: 'final, recap engines', what: 'PUT /room-recap-settings', a: b,
    change: () => api.put('/room-recap-settings', { ...engine, language: engine.language === 'he' ? 'en' : 'he' }),
    shows: async () => (await language.inputValue()) !== engine.language,
    reads: () => language.inputValue(),
    reopen: engines,
  });
  await api.put('/room-recap-settings', engine);
  await b.close();
});

test('Security review set-up: a target added, changed under typed text, and deleted elsewhere', async ({ browser }) => {
  const spec = { base_url: 'http://127.0.0.1:9', repo_path: root, environment: 'local', unsafe_methods_ok: false, path_excludes: [], expected: [], rate_rps: 3 };
  await api.post(`/workspaces/${ws}/security-targets`, { ...spec, name: 'first' });
  const a = await openWindow(browser, 'factory/new', ws);
  const wizard = a.page.getByTestId('security-review-setup');
  const open = async (): Promise<void> => {
    await a.page.getByTestId('factory-flow').click({ timeout: 45_000 });
    await a.page.getByTestId('pick-security-audit').click();
    await a.page.getByTestId('factory-security').getByRole('button', { name: 'Set up…' }).click();
    await a.page.getByTestId('srs-step-1').click({ timeout: 30_000 });
    await expect(wizard.getByText('first', { exact: true })).toBeVisible({ timeout: 30_000 });
  };
  await open();
  await wizard.getByLabel('Include first').check();
  let second = '';
  await prove({
    row: 'final, security targets', what: 'POST /workspaces/{id}/security-targets', a,
    change: async () => { second = (await api.post(`/workspaces/${ws}/security-targets`, { ...spec, name: 'second' })).id; },
    shows: async () => (await wizard.getByText('second', { exact: true }).count()) > 0,
    reads: () => text(wizard),
    reopen: open,
  });
  await expect(wizard.getByLabel('Include first')).toBeChecked();
  await wizard.getByTestId(`srs-target-${second}`).getByRole('button', { name: 'Edit' }).click();
  const url = wizard.getByTestId('srs-target-form').getByLabel('Base URL');
  await url.fill('http://127.0.0.1:9/mine');
  const notice = a.page.getByTestId('saved-elsewhere');
  await prove({
    row: 'final, security targets, typed text', what: 'the edited target renamed over REST', a,
    change: () => api.put(`/security-targets/${second}`, { ...spec, name: 'renamed' }),
    shows: async () => (await text(notice)).includes('was changed elsewhere'),
    reads: async () => `url: "${await url.inputValue()}"; notice: ${await text(notice)}`,
    reopen: open,
  });
  await expect(url).toHaveValue('http://127.0.0.1:9/mine');
  await expect(url).toBeFocused();
  await prove({
    row: 'final, security targets, typed text', what: 'the edited target deleted over REST', a,
    change: () => api.del(`/security-targets/${second}`),
    shows: async () => (await text(notice)).includes('was deleted elsewhere'),
    reads: () => text(notice),
    reopen: open,
  });
  await expect(url).toHaveValue('http://127.0.0.1:9/mine');
  await expect(wizard.getByTestId('srs-target-save')).toHaveText('Add target');
  await a.close();
});

test('Older goal loops: a history deleted elsewhere, from the list and while it is open', async ({ browser }) => {
  // No API makes an older loop any more: the reads are faked and the cue is
  // handed to the window (the daemon's side is covered in Rust).
  const loop = (id: string) => ({
    id, workspace_id: ws, name: `Loop ${id}`, repo_path: '/src/app', status: 'succeeded', phase: 'done', current_iteration: 1, iterations_started: 1, progress_pct: 100,
    elapsed_secs: 60, cost_usd: 0, context_digest: '', worktree_path: null, created_by: 'u', created_at: '2026-11-01T09:00:00Z', updated_at: '2026-11-01T10:00:00Z',
    definition: { title: `Loop ${id}`, summary: '', objectives: [], constraints: [], out_of_scope: [], success_signal: '', acceptance_criteria: [] },
    limits: { max_iterations: 6, max_runtime_secs: 7200, per_phase_timeout_secs: 900, max_attempts_per_executor: 3 },
    config: { mode: 'build', executors: [], planner: {}, evaluator: { provider: 'claude', model: '', prompt: '' }, digester: {}, definer: {} },
    ledger: { questions: [], verifications: [], next_action: '', last_failure_signature: '', repeated_failures: 0, review_summary: '', review_passed: false },
  });
  let rows = [loop('one'), loop('two'), loop('three')];
  const a = await openWindow(browser, 'home', ws);
  await a.page.route(`**/workspaces/${ws}/goal-loops`, (r) => r.fulfill({ json: rows }));
  await a.page.route('**/goal-loops/*?summary=true', (r) => {
    const hit = rows.find((l) => r.request().url().includes(`/goal-loops/${l.id}?`));
    return hit ? r.fulfill({ json: { loop: hit, iterations: [] } }) : r.fulfill({ status: 404, json: { message: 'not found' } });
  });
  await a.page.evaluate(() => { location.hash = '#/loops'; });
  const page = a.page.locator('.loops');
  await expect(page).toContainText('Loop one', { timeout: 30_000 });
  const gone = async (id: string): Promise<void> => {
    rows = rows.filter((l) => l.id !== id);
    await a.deliver({ type: 'resource_changed', kind: 'goal_loop', op: 'deleted' });
  };
  await prove({
    row: 'A/Loops: list', what: 'a history deleted elsewhere (faked list, delivered cue)', a,
    change: () => gone('one'),
    shows: async () => !(await page.innerText()).includes('Loop one'),
    proof: async () => undefined,
  });
  await page.getByText('Loop two').first().click();
  await expect(a.page).toHaveURL(/loops\/two/);
  // Deleted while it is shown, not while it is still loading.
  await expect(page.getByRole('heading', { name: 'Loop two' })).toBeVisible({ timeout: 20_000 });
  await gone('two');
  await expect(page.getByText('History deleted')).toBeVisible({ timeout: 20_000 });
  await expect(page).toContainText('Loop three');
  await a.close();
});

const openPanel = async (page: Page, name: string): Promise<void> => { await page.getByRole('button', { name }).first().click(); };

test('Home: the open Morning briefing gets a new report', async ({ browser }) => {
  seedInsights();
  const a = await openWindow(browser, 'home', ws);
  await openPanel(a.page, 'Morning briefing');
  const panel = a.page.getByTestId('morning-briefing');
  const done = panel.locator('[data-briefing-section="completed"]');
  await expect(done).toBeVisible({ timeout: 60_000 });
  await done.locator('summary').click();
  const item = done.locator('[data-briefing-completed="insight:daily:2026-09-26:2026-09-26"]');
  await prove({
    row: 'A/Home: morning briefing', what: 'report files written by a run, then the scheduler\'s insight_ready event', a,
    change: async () => {
      const dir = join(daemonDataDir(), 'insights', 'daily');
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, 'summary-daily-20260926_20260926.md'), '# Insights summary — Sat, 26 Sep 2026 (daily)\n\nMade while the briefing was open.\n');
      writeFileSync(join(dir, 'report-daily-20260926_20260926.html'), '<!doctype html><title>Daily</title>');
      await a.deliver({ type: 'insight_ready', period: 'daily 2026-09-26', session_id: null });
    },
    shows: async () => (await item.count()) === 1,
    reads: () => text(done),
    reopen: () => openPanel(a.page, 'Morning briefing'),
  });
  await expect(done, 'the section the person opened stays open').toHaveAttribute('open', '');
  await a.close();
});

test('Home: the open Work timeline gets a commit made in a terminal', async ({ browser }) => {
  const git = (...args: string[]): void => { execFileSync('git', ['-C', root, ...args], { stdio: 'ignore' }); };
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  writeFileSync(join(root, 'README.md'), '# Live\n');
  git('add', '.');
  git('commit', '-q', '-m', 'First commit');
  await api.post(`/workspaces/${ws}/repos`, { path: root, name: 'live-timeline' });
  const a = await openWindow(browser, 'home', ws);
  await openPanel(a.page, 'Work timeline');
  const panel = a.page.getByTestId('work-timeline');
  await expect(panel).toContainText('First commit', { timeout: 60_000 });
  const search = panel.getByRole('searchbox', { name: 'Search work timeline' });
  await search.fill('commit');
  await prove({
    row: 'A/Home: work timeline', what: 'git commit in a terminal', a,
    change: async () => git('commit', '-q', '--allow-empty', '-m', 'Second commit'),
    shows: async () => (await panel.innerText()).includes('Second commit'),
    reads: () => text(panel.locator('.tl-list')),
    reopen: () => openPanel(a.page, 'Work timeline'),
  });
  await expect(search).toHaveValue('commit');
  await expect(search).toBeFocused();
  await a.close();
});
