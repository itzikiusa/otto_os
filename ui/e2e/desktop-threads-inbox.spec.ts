import { test, expect, devices, type APIRequestContext, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { requireThreadMeta } from './daemonFeatures';
import { expectFullyInViewport, expectNoHorizontalOverflow, showThreadList } from './helpers';
import type { BackgroundTask } from '../src/lib/api/types';

// ─────────────────────────────────────────────────────────────────────────────
// The Threads sidebar as an inbox (docs/features/threads.md "The sidebar"),
// driven through the isolated daemon's fake agent CLIs (global-setup shims
// codex → otto-fake-codex, claude → otto-fake-claude). The fakes answer by
// prompt: an echo, `ask` (a command approval), `question form` (a question),
// `fail` (a failed turn) and `hang` (runs until stopped).
// ─────────────────────────────────────────────────────────────────────────────

let ctx: APIRequestContext;
let base = '';
let wsId = '';
let root = '';
const ids: Record<string, string> = {};

async function waitStatus(id: string, ok: (r: Record<string, unknown>) => boolean): Promise<Record<string, unknown>> {
  let last: Record<string, unknown> = {};
  for (let i = 0; i < 120; i++) {
    last = (await (await ctx.get(`${base}/api/v1/runtime-sessions/${id}`)).json()) as Record<string, unknown>;
    if (ok(last)) return last;
    await new Promise((r) => setTimeout(r, 250));
  }
  const ev = await (await ctx.get(`${base}/api/v1/runtime-sessions/${id}/events?after_sequence=0`)).text();
  throw new Error(`thread ${id} never reached the state: ${JSON.stringify({ status: last.status, last_turn_status: last.last_turn_status })} ${ev.slice(-1500)}`);
}

async function thread(key: string, provider: string, folder: string, title: string, prompt: string | null): Promise<string> {
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider, cwd: join(root, folder), title, access_mode: 'approval-required' } });
  expect(r.ok(), await r.text()).toBeTruthy();
  const id = (await r.json()).id as string;
  ids[key] = id;
  if (prompt) await send(id, prompt);
  return id;
}

async function send(id: string, text: string): Promise<void> {
  const r = await ctx.post(`${base}/api/v1/runtime-sessions/${id}/prompt`, { data: { text } });
  expect(r.ok(), await r.text()).toBeTruthy();
}

// One seeded set of threads: a failure must not re-run beforeAll in a new worker.
test.describe.configure({ mode: 'serial' });

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
});

test.beforeAll(async () => {
  const c = await apiCtx();
  ctx = c.ctx;
  base = c.base;
  root = mkdtempSync(join(tmpdir(), 'otto-e2e-inbox-'));
  for (const f of ['harbor', 'harbor-api', 'fieldnotes', 'dotfiles']) {
    mkdirSync(join(root, f));
    writeFileSync(join(root, f, 'README.md'), `# ${f}\n`);
  }
  // Two of the projects are git repos, so their rows show a branch.
  for (const [f, branch] of [['harbor', 'feat/offline-sync'], ['harbor-api', 'feat/search-rate-limit']]) {
    const git = (...a: string[]) => execFileSync('git', ['-c', 'user.email=e2e@otto.test', '-c', 'user.name=e2e', ...a], { cwd: join(root, f) });
    git('init', '-q', '-b', branch);
    git('add', '.');
    git('commit', '-qm', 'init');
  }
  const r = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Inbox WS', root_path: root } });
  expect(r.ok(), await r.text()).toBeTruthy();
  wsId = (await r.json()).id as string;
  await thread('done', 'claude', 'fieldnotes', 'Rewrite the quickstart guide', 'hello there');
  await thread('idle', 'codex', 'harbor', 'Fix the flaky checkout test', 'hello');
  await thread('approval', 'codex', 'harbor-api', 'Rate limit the public search endpoint', 'ask');
  await thread('question', 'codex', 'harbor', 'Pick a sync strategy', 'question form');
  await thread('failed', 'codex', 'dotfiles', 'Speed up zsh startup', 'limit');
  await thread('working', 'codex', 'harbor', 'Dark mode for the notes editor', 'hang');
  await waitStatus(ids.approval, (s) => s.status === 'awaiting_permission');
  await waitStatus(ids.question, (s) => s.status === 'awaiting_permission');
  await waitStatus(ids.failed, (s) => s.last_turn_status === 'failed');
  await waitStatus(ids.working, (s) => s.status === 'working');
  await waitStatus(ids.idle, (s) => s.status === 'idle' && s.last_turn_status === 'completed');
});

test.afterAll(async () => {
  if (ctx && wsId) {
    const rows = (await (await ctx.get(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`)).json()) as { id: string }[];
    for (const s of rows) await ctx.post(`${base}/api/v1/runtime-sessions/${s.id}/close`).catch(() => {});
  }
  await ctx?.dispose();
  if (root) rmSync(root, { recursive: true, force: true });
});

async function open(page: Page, focus: string, phone = false): Promise<void> {
  await page.addInitScript((id) => {
    if (sessionStorage.getItem('inbox-init')) return;
    sessionStorage.setItem('inbox-init', '1');
    localStorage.setItem('otto_workspace', id as string);
    localStorage.removeItem('otto_threads_v1');
  }, wsId);
  await page.goto(`/#/threads/${focus}`);
  if (!phone) await expect(page.getByTestId('threads-sidebar')).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId(`runtime-thread-${focus}`)).toBeVisible({ timeout: 30_000 });
}

const SHOTS = process.env.OTTO_SHOTS_DIR ?? '';
const row = (page: Page, key: string) => page.getByTestId(`thread-row-${ids[key]}`);
const word = (page: Page, key: string) => page.getByTestId(`thread-status-${ids[key]}`);

/** A turn that ends while another thread is in front leaves it unread ("Done"). */
async function finishDone(page: Page): Promise<void> {
  await send(ids.done, 'hello again');
  await expect(word(page, 'done')).toHaveText('Done', { timeout: 30_000 });
}

test('the sidebar is an inbox: status words, workspace headings, rows in place, a History fold', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1000 });
  await open(page, ids.idle);
  await finishDone(page);
  const side = page.getByTestId('threads-sidebar');
  const main = side.getByTestId('threads-active-list');

  // One word per row, the same vocabulary everywhere.
  await expect(word(page, 'approval')).toHaveText('Needs you');
  await expect(row(page, 'approval').locator('.tr-detail')).toHaveText('wants to run make clean');
  await expect(word(page, 'question')).toHaveText('Needs you');
  await expect(row(page, 'question').locator('.tr-detail')).toHaveText(/\?$/); // the question's own words
  await expect(word(page, 'failed')).toHaveText('Limited'); // its `limit` turn hit the usage limit
  await expect(word(page, 'idle')).toHaveText('Idle');
  await expect(row(page, 'idle').locator('.tr-detail')).toHaveText(/^finished (just now|\d+ (s|min) ago)$/);

  // Newest first under its workspace: no status lifts a row — flat across projects.
  const order = await main.locator('[data-testid^="thread-row-"]').evaluateAll((els) => els.map((e) => e.getAttribute('data-testid')!.slice('thread-row-'.length)));
  const mine = order.filter((id) => Object.values(ids).includes(id)); // other specs' threads share the daemon
  const placed = [ids.working, ids.failed, ids.question, ids.approval, ids.idle, ids.done];
  expect(mine).toEqual(placed);
  const heading = side.getByTestId(`threads-workspace-${wsId}`);
  await expect(heading).toContainText('Inbox WS');

  // A row: title, then status · project · branch · agent.
  await expect(row(page, 'approval').locator('.tr-proj')).toHaveText('harbor-api');
  await expect(row(page, 'approval').locator('.tr-branch')).toHaveText('feat/search-rate-limit', { timeout: 15_000 });
  await expect(row(page, 'approval').getByTestId('project-badge')).toHaveText('HA');
  // A branch is never cut short: it shows whole or not at all, and the tooltip has it.
  for (const k of ['approval', 'idle', 'question']) {
    const branch = row(page, k).locator('.tr-branch');
    await expect(branch).toHaveCount(1, { timeout: 15_000 });
    expect(await branch.evaluate((el) => {
      const box = el.getBoundingClientRect();
      const line = el.closest('.tr-places')!.getBoundingClientRect();
      const drawn = box.top < line.bottom - 1;
      return !drawn || line.width < 1 || (el.scrollWidth <= el.clientWidth + 1 && box.right <= line.right + 1);
    }), k).toBe(true);
    await expect(row(page, k).locator('.tr-main')).toHaveAttribute('title', / · on feat\//);
  }

  // The working thread stays in the list, saying for how long.
  await expect(main.getByTestId(`thread-row-${ids.working}`)).toBeVisible();
  // The elapsed time shows once this window has seen the turn start (the inbox
  // reads only waiting threads after a reload — perf pass, threadInbox.svelte.ts).
  await expect(word(page, 'working')).toHaveText('Working', { timeout: 15_000 });
  // A workspace folds; the thread in front of you stays in sight.
  await heading.click();
  await expect(main.getByTestId(`thread-row-${ids.working}`)).toHaveCount(0);
  await expect(main.getByTestId(`thread-row-${ids.idle}`)).toBeVisible();
  await heading.click();
  await expect(main.getByTestId(`thread-row-${ids.working}`)).toBeVisible();

  // The counts filter the list; a second press brings every row back in place.
  const working = side.getByTestId('threads-working-filter');
  await expect(working).toHaveText(/^[1-9]\d* working$/);
  await working.click();
  await expect(working).toHaveAttribute('aria-pressed', 'true');
  await expect(main.getByTestId(`thread-row-${ids.working}`)).toBeVisible();
  await expect(main.getByTestId(`thread-row-${ids.approval}`)).toHaveCount(0);
  await working.click();
  await expect(main.getByTestId(`thread-row-${ids.approval}`)).toBeVisible();
  const again = await main.locator('[data-testid^="thread-row-"]').evaluateAll((els) => els.map((e) => e.getAttribute('data-testid')!.slice('thread-row-'.length)));
  expect(again.filter((id) => placed.includes(id))).toEqual(placed);

  // History starts folded.
  const history = side.getByTestId('threads-history-toggle');
  await expect(history).toHaveAttribute('aria-expanded', 'false');
  // Its arrow stands before the word, as in Agents.
  expect((await history.locator('svg').first().boundingBox())!.x).toBeLessThan((await history.locator('.if-name').boundingBox())!.x);

  // Opening the Done thread reads it: it is Idle, and still says when it finished.
  await row(page, 'done').locator('.tr-main').click();
  await expect(word(page, 'done')).toHaveText('Idle');
  await expect(row(page, 'done').locator('.tr-detail')).toHaveText(/^finished (just now|\d+ (s|min) ago)$/);

  // Other specs share this daemon and can finish turns between key presses.
  // Limit the navigation check to these fixture paths so its neighbors hold.
  await side.getByTestId('threads-search').fill(root.split('/').at(-1)!);
  await expect(main.locator('[data-testid^="thread-row-"]')).toHaveCount(6);
  const doneMain = row(page, 'done').locator('.tr-main');
  await doneMain.focus();
  const above = await main.evaluate((list, id) => {
    const rows = [...list.querySelectorAll<HTMLElement>('.tr-main')];
    const at = rows.findIndex((r) => r.closest(`[data-testid="thread-row-${id}"]`));
    return rows[at - 1]?.closest('[data-testid]')?.getAttribute('data-testid') ?? null;
  }, ids.done);
  expect(above).not.toBeNull();
  await page.keyboard.press('ArrowUp');
  await expect(page.getByTestId(above!).locator('.tr-main')).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(doneMain).toBeFocused();

  // After a reload (no live event for the turn already running, no read): still
  // its elapsed time, from the row's derived `meta.last_turn_started_at`. A
  // row counts in minutes, so look at it a few minutes later.
  await page.clock.setFixedTime(Date.now() + 4 * 60_000);
  await page.reload();
  await expect(word(page, 'working')).toHaveText('Working', { timeout: 15_000 });
  await expect(row(page, 'working').locator('.tr-detail')).toHaveText(/(^|, )\d+ min$/);
});

test('the counts sit above the list and History stays pinned above the footer', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page, ids.idle);
  const side = page.getByTestId('threads-sidebar');
  const fold = side.getByTestId('threads-working-filter');
  const main = side.getByTestId('threads-active-list');
  const history = side.getByTestId('threads-history-toggle');
  await expect(fold).toBeVisible();
  // The counts stay above the scrolling list; History stays pinned between
  // the list and the footer.
  expect(await fold.evaluate((el) => !!el.closest('.th-scroll'))).toBe(false);
  expect(await history.evaluate((el) => !!el.closest('.th-scroll'))).toBe(false);
  expect((await fold.boundingBox())!.y).toBeLessThan((await main.boundingBox())!.y);
  // …and History sits at the pane's bottom: above its footer when visible, else its own edge.
  const footEl = side.locator('.side-pane-foot');
  const sideBox = (await side.boundingBox())!;
  const bottom = (await footEl.isVisible()) ? (await footEl.boundingBox())!.y : sideBox.y + sideBox.height;
  const h = (await history.boundingBox())!;
  expect(bottom - (h.y + h.height)).toBeLessThan(60);
  // An open History fold takes at most ~40 % of the sidebar and scrolls inside.
  const sb = (await side.boundingBox())!;
  const folds = (await side.locator('.th-folds').boundingBox())!;
  expect(folds.height).toBeLessThanOrEqual(sb.height * 0.42);
});

test('Group by project brings back the folders and is remembered', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 1000 });
  await open(page, ids.idle);
  const side = page.getByTestId('threads-sidebar');
  await side.getByTestId('threads-project-filter').click();
  await page.getByTestId('threads-group-by-project').click();
  await page.keyboard.press('Escape');
  const harbor = side.getByRole('region', { name: 'Project harbor', exact: true });
  await expect(harbor).toBeVisible();
  await expect(harbor.getByTestId(`thread-row-${ids.question}`)).toBeVisible();
  // A working thread stays in its project too.
  await expect(harbor.getByTestId(`thread-row-${ids.working}`)).toBeVisible();
  await page.reload();
  await expect(side.getByRole('region', { name: 'Project harbor', exact: true })).toBeVisible({ timeout: 30_000 });
  await side.getByTestId('threads-project-filter').click();
  await page.getByTestId('threads-group-by-project').click();
  await page.keyboard.press('Escape');
  await expect(side.getByRole('region', { name: 'Project harbor', exact: true })).toHaveCount(0);
});

test('pin and Move to History act at once with one Undo notice; ⌘Z undoes outside a text field', async ({ page }) => {
  await requireThreadMeta(ctx, base);
  await page.setViewportSize({ width: 1600, height: 1000 });
  await open(page, ids.idle);
  const side = page.getByTestId('threads-sidebar');
  const undo = page.locator('.toast', { hasText: /Pinned|History|Active/ }).locator('.toast-action');

  // Pin: no question, the row moves to Pinned, Undo puts it back.
  await row(page, 'failed').hover();
  await page.getByTestId(`thread-pin-${ids.failed}`).click();
  await expect(side.getByTestId(`thread-pinned-${ids.failed}`)).toBeVisible();
  await expect(page.locator('.toast', { hasText: 'Pinned' })).toBeVisible();
  await undo.click();
  await expect(side.getByTestId(`thread-pinned-${ids.failed}`)).toHaveCount(0);
  await expect(row(page, 'failed')).toBeVisible();

  // Move to History from the row's menu; a second action replaces the notice.
  await row(page, 'idle').locator('.tr-main').click({ button: 'right' });
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Move to History' }).click();
  await expect(side.getByTestId('threads-active-list').getByTestId(`thread-row-${ids.idle}`)).toHaveCount(0);
  await expect(page.locator('.toast', { hasText: 'Moved to History' })).toBeVisible();
  await expect(page.locator('.toast', { hasText: 'Pinned' })).toHaveCount(0);

  // ⌘Z inside the composer is the field's own undo …
  await page.getByTestId(`runtime-thread-${ids.idle}`).getByTestId('runtime-composer').focus();
  await page.keyboard.press('Meta+z');
  await expect(page.locator('.toast', { hasText: 'Moved to History' })).toBeVisible();
  // … elsewhere it is the notice's Undo.
  await side.getByTestId('threads-search').focus();
  await page.locator('body').click({ position: { x: 900, y: 400 } });
  await page.keyboard.press('Meta+z');
  await expect(side.getByTestId('threads-active-list').getByTestId(`thread-row-${ids.idle}`)).toBeVisible();
  await expect(page.locator('.toast', { hasText: 'Moved to History' })).toHaveCount(0);

  // Dismissing a side chat acts at once; Undo brings it back.
  const composer = page.getByTestId(`runtime-thread-${ids.idle}`).getByTestId('runtime-composer');
  await composer.fill('/btw what changed so far?');
  await composer.press('Enter');
  const sideChat = page.getByTestId('threads-side-chat');
  await expect(sideChat.getByTestId('side-chat-dismiss')).toBeVisible({ timeout: 15_000 });
  await sideChat.getByTestId('side-chat-dismiss').click();
  await expect(sideChat.getByTestId('side-chat-dismiss')).toHaveCount(0);
  await page.locator('.toast', { hasText: 'Side chat dismissed' }).locator('.toast-action').click();
  await expect(sideChat.getByTestId('side-chat-dismiss')).toBeVisible({ timeout: 15_000 });
});

test('the footer meter shows the focused agent’s tightest plan window and opens Usage', async ({ page }) => {
  // The isolated daemon has no CLI login files, so its answer is stubbed with
  // the daemon's own shape (GET /usage/limits, lib/api/types/usage-limits.ts).
  let used = 62;
  await page.route('**/api/v1/usage/limits', (route) => {
    const now = Date.now();
    const iso = (t: number) => new Date(t).toISOString();
    void route.fulfill({
      json: {
        generated_at: iso(now),
        stale_after_secs: 1800,
        accounts: [
          {
            key: 'codex:default', provider: 'codex', account_id: null, label: 'Default Codex login', source: 'default', status: 'ok', reason: null, plan: 'pro',
            taken_at: iso(now - 60_000), credits: null, limit_reached: null,
            windows: [
              { id: 'primary', name: '5-hour', window_minutes: 300, used_percent: used, left_percent: 100 - used, resets_at: iso(now + 7_200_000), reset_since_snapshot: false },
              { id: 'secondary', name: 'Weekly', window_minutes: 10080, used_percent: 20, left_percent: 80, resets_at: iso(now + 86_400_000), reset_since_snapshot: false },
            ],
          },
        ],
      },
    });
  });
  await page.setViewportSize({ width: 1600, height: 1000 });
  await open(page, ids.idle);
  const btn = page.getByTestId('threads-open-usage');
  await expect(page.getByTestId('threads-usage-meter')).toHaveText('62%');
  await expect(btn).toContainText('5h');
  await expect(btn).toHaveAttribute('title', /5-hour: 38% left · resets in /);
  await expect(btn).toHaveAttribute('title', /Weekly: 80% left/);
  await expect(btn).not.toHaveClass(/warning|danger/);
  if (SHOTS) for (const scheme of ['dark', 'light'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.getByTestId('threads-sidebar').screenshot({ path: join(SHOTS, `after-meter-${scheme}.png`) });
  }

  // A Claude thread: no Claude numbers here, so no meter — and no footer at
  // all (it has nothing to say); Usage stays in the list's filter menu.
  await row(page, 'done').locator('.tr-main').click();
  await expect(page.getByTestId('threads-usage-meter')).toHaveCount(0);
  await expect(btn).toHaveCount(0);
  await expect(page.getByTestId('threads-sidebar').locator('.side-pane-foot')).toBeHidden();
  await page.getByTestId('threads-project-filter').click();
  await expect(page.getByTestId('threads-project-filter-popover').getByRole('button', { name: 'Usage…' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('threads-project-filter-popover')).toHaveCount(0);

  // ≥ 80 % used is a warning (the next poll / a reload brings it).
  used = 85;
  await row(page, 'idle').locator('.tr-main').click();
  await page.reload();
  await expect(page.getByTestId('threads-usage-meter')).toHaveText('85%', { timeout: 30_000 });
  await expect(btn).toHaveClass(/warning/);
  await btn.click();
  await expect(page.getByTestId('usage-remaining')).toBeVisible({ timeout: 30_000 });
});


test('screenshots: the sidebar, light and dark, desktop and phone', async ({ page, browser }, info) => {
  test.skip(!SHOTS, 'set OTTO_SHOTS_DIR to take screenshots');
  const tag = process.env.OTTO_SHOTS_TAG ?? 'after';
  await page.setViewportSize({ width: 1600, height: 1000 });
  await open(page, ids.idle);
  await finishDone(page).catch(() => {});
  for (const scheme of ['dark', 'light'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: join(SHOTS, `${tag}-desktop-${scheme}.png`) });
  }
  const phone = await browser.newContext({ ...devices['iPhone 14'], storageState: info.project.use.storageState as string, baseURL: info.project.use.baseURL });
  const p = await phone.newPage();
  await open(p, ids.idle, true);
  await showThreadList(p);
  await expectFullyInViewport(p, p.getByTestId('threads-sidebar'), 'threads list page');
  await expectNoHorizontalOverflow(p);
  for (const scheme of ['dark', 'light'] as const) {
    await p.emulateMedia({ colorScheme: scheme });
    await p.screenshot({ path: join(SHOTS, `${tag}-phone-${scheme}.png`) });
  }
  await phone.close();
});


async function openNativeWorker(page: Page, key: string, seconds: number) {
  await page.setViewportSize({ width: 1600, height: 1000 });
  const id = await thread(key, 'claude', 'fieldnotes', 'Native subagent inbox', null);
  await open(page, id);
  const conversation = page.getByTestId(`runtime-thread-${id}`);
  const input = conversation.getByTestId('runtime-composer');
  await input.fill(`agent ${seconds}`);
  await input.press('Enter');
  const running = await waitStatus(id, (row) => Array.isArray(row.background_tasks) &&
    row.background_tasks.some((task) => task.kind === 'agent' && task.label === 'PR sweep'));
  const task = (running.background_tasks as BackgroundTask[]).find((t) => t.kind === 'agent' && t.label === 'PR sweep')!;
  await expect(conversation.getByText("I'm waiting for the PR sweep to come back.")).toBeVisible();

  const sidebar = page.getByTestId('threads-sidebar');
  await sidebar.getByTestId(`thread-family-fold-${id}`).click();
  const native = sidebar.locator(`[data-testid^="thread-native-task-${id}-"]`);
  await expect(native).toHaveCount(1);
  await expect(native).toHaveAttribute('data-child-kind', 'internal');
  await expect(native).toContainText('PR sweep');
  await expect(native.getByText('Subagent', { exact: true })).toBeVisible();
  await expect(native).toContainText('Working');
  expect(await native.evaluate((row) => getComputedStyle(row, '::before').borderInlineStartStyle)).toBe('dashed');
  await native.click();

  const pane = page.getByTestId('runtime-subagent-task-pane');
  await expect(pane).toBeVisible();
  await expect(pane).toHaveAttribute('data-item', task.item_id ?? task.id);
  await expect(pane.getByText('Sweep the open PRs')).toBeVisible();
  await expect(pane.getByText(/^Activity \([1-9]\d*\)$/)).toBeVisible();
  await expect(pane.getByText('Looking at PRs')).toBeVisible();
  return { id, native, pane, task };
}

test('stopping a native subagent from its task pane settles that task', async ({ page }) => {
  const { id, native, pane, task } = await openNativeWorker(page, 'native-stop', 120);
  const stop = pane.getByRole('button', { name: 'Stop PR sweep', exact: true });
  const requested = page.waitForResponse((r) => r.request().method() === 'POST' &&
    new URL(r.url()).pathname.startsWith(`/api/v1/runtime-sessions/${id}/tasks/`) && r.url().endsWith('/stop'));
  await stop.click();
  const response = await requested;
  expect(response.ok(), await response.text()).toBeTruthy();
  expect(await response.json()).toMatchObject({ task_id: task.id, outcome: 'native' });
  await waitStatus(id, (row) => !Array.isArray(row.background_tasks) ||
    !row.background_tasks.some((work) => work.id === task.id));
  await expect(pane).toHaveAttribute('data-item', task.item_id ?? task.id);
  await expect(pane.locator('.stp-status')).toHaveAttribute('data-tone', 'stopped');
  await expect(pane.locator('.stp-status')).toHaveText(/^\s*Stopped\b/);
  await expect(stop).toBeHidden();
  await expect(native).toHaveCount(1);
  await expect(native).toContainText('Stopped');
});

test('a naturally completed native subagent reopens with its result from the conversation and details', async ({ page }) => {
  const { id, native, pane } = await openNativeWorker(page, 'native-result', 15);
  await expect(pane.getByText('Found 2 open PRs')).toBeVisible({ timeout: 30_000 });

  await page.getByTestId('threads-more-back').click();
  await expect(pane).toBeHidden();
  const strip = page.getByTestId(`thread-pane-${id}`).getByRole('region', { name: 'Delegated work' });
  const row = strip.getByRole('button', { name: /PR sweep.*Internal · Subagent.*Done/ });
  await row.click();
  await expect(pane.getByText('Found 2 open PRs')).toBeVisible();
  await page.getByTestId('threads-more-back').click();
  await expect(pane).toBeHidden();
  const toggle = page.getByTestId('open-side-panel');
  if (await toggle.getAttribute('aria-expanded') !== 'true') await toggle.click();
  const inspector = page.getByTestId('threads-inspector');
  const details = inspector.getByTestId('thread-details-card');
  await details.getByTestId('details-previous').click();
  const task = details.getByTestId('details-subagent').filter({ hasText: 'PR sweep' });
  await expect(task).toHaveCount(1);
  await task.getByRole('button', { name: /PR sweep/ }).click();
  await expect(pane.getByText('Sweep the open PRs')).toBeVisible();
  await expect(pane.getByText('Looking at PRs')).toBeVisible();
  await expect(pane.getByText('Found 2 open PRs')).toBeVisible();
  await expect(native).toHaveCount(1);
});

test('same-name projects use their shortest distinct paths in the filter and grouped sidebar', async ({ page }) => {
  const folders = ['client/api', 'server/api'];
  for (const folder of folders) {
    mkdirSync(join(root, folder), { recursive: true });
    const id = await thread(folder, 'codex', folder, `Check ${folder}`, 'hello');
    await waitStatus(id, (s) => s.status === 'idle' && s.last_turn_status === 'completed');
  }
  await page.setViewportSize({ width: 1600, height: 1000 });
  await open(page, ids.idle);
  const side = page.getByTestId('threads-sidebar');
  await side.getByTestId('threads-project-filter').click();
  const filter = page.getByTestId('threads-project-filter-popover');
  for (const folder of folders) await expect(filter.getByText(folder, { exact: true })).toBeVisible();
  await filter.getByTestId('threads-group-by-project').click();
  await page.keyboard.press('Escape');
  for (const folder of folders) {
    const group = side.getByRole('region', { name: `Project ${folder}`, exact: true });
    await expect(group.getByTestId(`thread-row-${ids[folder]}`)).toBeVisible();
    await expect(group.getByRole('button', { name: `New thread in ${folder}`, exact: true })).toHaveCount(1);
  }
});
